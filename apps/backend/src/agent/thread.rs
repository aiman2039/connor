use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cancel::RunCancel;
use super::proposal::PlanProposal;
use super::run_phase::{IllegalTransition, RunEvent, RunMachine, RunPhase, RunPhaseView};
use super::threads::turn::Turn;
use super::todo::{TodoHelpers, TodoItem, TodoStatus};
use super::tools::Approval;
use super::turn_gate::TurnGateState;
use crate::llm::{ContentBlock, ImageRef, Message, RateLimit, Role, StopReason, Usage};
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
    /// What a paused run waits for. Set exactly while the run is paused.
    pub pending: Option<Pending>,
    /// Results of the current tool step that its pause already had, kept from the
    /// decision until the step ends: a restart in between answers only the other calls
    /// "interrupted" (see [`Self::close_interrupted`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::agent) step_results: Vec<ContentBlock>,
    /// Exact commands the user allowed for the rest of the thread.
    pub allowed_commands: BTreeSet<Vec<String>>,
    /// Exact commands the user allowed to run without the sandbox for the thread.
    #[serde(default)]
    pub unsandboxed_commands: BTreeSet<Vec<String>>,
    /// MCP tools `(server, tool)` the user allowed for the rest of the thread.
    #[serde(default)]
    pub allowed_mcp_tools: BTreeSet<(String, String)>,
    /// Hosts the user let `web_fetch` read for the rest of the thread (`permissions: ask`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub allowed_web_hosts: BTreeSet<String>,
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
    /// The scope context pack sent in the system prompt (#724), built once for the scope
    /// so the prompt stays the same (and cached) while the thread runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_pack: Option<super::scope_pack::ScopePack>,
    /// Digest of the scope pack text last sent; a different pack adds a note to the next
    /// message (#728). Saved, so a reopened thread notes a change made meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_digest: Option<String>,
    /// The user's changes to the system prompt: parts turned off, files pinned (#728).
    #[serde(
        default,
        skip_serializing_if = "super::prompt_parts::PromptParts::is_empty"
    )]
    pub prompt_parts: super::prompt_parts::PromptParts,
    /// Tool calls per tool and the pack sections they named (#728), to tune the budgets.
    #[serde(default, skip_serializing_if = "super::ContextUse::is_empty")]
    pub context_use: super::ContextUse,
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
    /// The agent's timed model calls (compaction not included).
    #[serde(default)]
    pub speed: crate::llm::ModelSpeed,
    /// Plan mode (`/plan`): the agent may read and propose; writes and commands that are
    /// not read-only are refused without asking.
    #[serde(default)]
    pub plan: bool,
    /// A read-only child of a lead (`spawn_thread { plan: true }`, #782): plan mode stays
    /// on for every run, and neither the model nor `/plan off` turns it off.
    #[serde(default)]
    pub plan_locked: bool,
    /// The model's checklist (`todo` tool); each call replaces it.
    #[serde(default)]
    pub todos: Vec<TodoItem>,
    /// The model's plan (`propose_plan` tool); each call replaces it.
    #[serde(default)]
    pub proposal: Option<PlanProposal>,
    /// Run events the frontends show as notice lines (compaction, checks, hooks, …), with
    /// where they happened. The store writes them as `notice` records, so a reopened
    /// thread shows them where a live run did.
    #[serde(skip)]
    pub notices: Vec<ThreadNotice>,
    /// How many of `notices` the thread log holds; [`super::ThreadStore::save`] writes
    /// the rest.
    #[serde(skip)]
    pub notices_saved: usize,
    /// Set by a frontend (Esc, ACP `session/cancel`) to stop the run:
    /// a model call or tool in progress stops, tool calls not yet run are answered
    /// "cancelled", and no further model call is made. Not saved.
    #[serde(skip)]
    pub cancel: Option<RunCancel>,
    /// The commands that run in the background; `None`: this thread runs none. A frontend
    /// that lets the user write while they go on sets it. Not saved.
    #[serde(skip)]
    pub jobs: Option<std::sync::Arc<crate::process::ProcessJobs>>,
    /// The pick for a paused `ask_user` question, set just before the run resumes. Not saved.
    #[serde(skip)]
    pub pending_answer: Option<super::QuestionAnswer>,
    /// The turn-end gate of the current turn; `None` until a call that can change files
    /// runs. Saved, so a paused or restarted run keeps its baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_gate: Option<TurnGateState>,
    /// The current user turn (see [`Turn`]); `None` in a log from before it was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::agent) turn: Option<Turn>,
    /// The ids of the queued messages that the run took and that the queue may still have:
    /// they are never taken again.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(in crate::agent) steered: BTreeSet<u64>,
    /// Components below the scope whose local rules were added to a tool result (#960).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub loaded_components: BTreeSet<String>,
    /// The history handoff a CLI instance's new session gets before the next message,
    /// after the thread moved to it with history (#544). Cleared once a turn sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_seed: Option<String>,
    /// The rate limit the last run stopped on; cleared when the next run starts. Saved, so
    /// thread lists show the limit and its reset time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimit>,
    /// A lead's `wait_threads` call in progress (#657). Saved when the wait starts and
    /// cleared when it ends; after a restart the user may resume it
    /// (`AgentRunner::resume_wait`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked_wait: Option<ParkedWait>,
    /// Where the current run is (see [`RunMachine`]). Not saved as a phase: a saved
    /// thread is `Paused` when `pending` is set, else `Idle`. The transitions go into
    /// the thread log for replay.
    #[serde(skip)]
    pub run: RunMachine,
}

impl AgentThread {
    /// Takes the user's prompt switches and pins from `source`, and its scope pack when
    /// the scope is the same (a new scope builds its own): a fork or a fresh thread keeps
    /// its context without summarising it again (#728).
    pub fn carry_context_from(&mut self, source: &Self) {
        self.prompt_parts.clone_from(&source.prompt_parts);
        if self.scope == source.scope {
            self.scope_pack.clone_from(&source.scope_pack);
            self.pack_digest.clone_from(&source.pack_digest);
        }
    }

    pub fn new(id: String, scope: String, goal: String) -> Self {
        Self {
            id,
            scope,
            goal,
            messages: Vec::new(),
            pending: None,
            step_results: Vec::new(),
            allowed_commands: BTreeSet::new(),
            unsandboxed_commands: BTreeSet::new(),
            allowed_mcp_tools: BTreeSet::new(),
            allowed_web_hosts: BTreeSet::new(),
            base_scope: None,
            scope_grants: BTreeSet::new(),
            rules_digest: None,
            summary: None,
            scope_pack: None,
            pack_digest: None,
            prompt_parts: super::prompt_parts::PromptParts::default(),
            context_use: super::ContextUse::default(),
            context_tokens: 0,
            compacted_messages: 0,
            rewritten_messages: BTreeMap::new(),
            usage: Usage::default(),
            speed: crate::llm::ModelSpeed::default(),
            plan: false,
            plan_locked: false,
            todos: Vec::new(),
            proposal: None,
            notices: Vec::new(),
            notices_saved: 0,
            cancel: None,
            jobs: None,
            pending_answer: None,
            turn_gate: None,
            turn: None,
            steered: BTreeSet::new(),
            loaded_components: BTreeSet::new(),
            handoff_seed: None,
            rate_limit: None,
            parked_wait: None,
            run: RunMachine::default(),
        }
    }

    /// Drops the whole context the model sees (`/clear`): the messages, the summary and
    /// the turn state. The thread log keeps the old messages; the next turn starts fresh.
    pub fn clear_context(&mut self) {
        let at = self.messages.len();
        self.drop_leading(at);
        self.summary = None;
        self.context_tokens = 0;
        self.turn = None;
        self.handoff_seed = None;
        self.loaded_components.clear();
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

    /// Keeps a tool call (or result) of an agent CLI for the thread log, cut to a size that
    /// a list can show. The calls stay in the CLI's own session: no model gets these.
    pub fn note_tool(&mut self, event: AgentEvent) {
        let event = match event {
            AgentEvent::ToolCall { id, name, input } => AgentEvent::ToolCall {
                id,
                name,
                input: Self::short_input(input),
            },
            AgentEvent::ToolResult {
                id,
                content,
                is_error,
            } => AgentEvent::ToolResult {
                id,
                content: content.chars().take(LOGGED_TOOL_CHARS).collect(),
                is_error,
            },
            _ => return,
        };
        self.notices.push(ThreadNotice {
            at: self.compacted_messages + self.messages.len(),
            event,
        });
    }

    /// The fields of a tool input that name what it is about, when the whole is long.
    fn short_input(input: serde_json::Value) -> serde_json::Value {
        if input.to_string().len() <= LOGGED_TOOL_CHARS {
            return input;
        }
        let kept = ["path", "command", "pattern"]
            .into_iter()
            .filter_map(|key| {
                let text = input.get(key)?.as_str()?;
                let text: String = text.chars().take(LOGGED_TOOL_CHARS / 2).collect();
                Some((key.to_string(), text.into()))
            });
        serde_json::Value::Object(kept.collect())
    }

    /// Starts a turn: call it before the user's prompt is added.
    pub(crate) fn begin_turn(&mut self) {
        let unchecked = self.turn.as_ref().is_some_and(|turn| turn.unchecked);
        let files = if unchecked {
            self.turn_files()
        } else {
            BTreeSet::new()
        };
        self.turn_gate = self
            .turn_gate
            .take()
            .filter(|_| unchecked)
            .map(|gate| TurnGateState {
                sent_back: 0,
                ..gate
            });
        let joins = self.messages.last().is_some_and(|m| m.role == Role::User);
        self.turn = Some(Turn {
            start: self.compacted_messages + self.messages.len() - usize::from(joins),
            files,
            ..Turn::default()
        });
    }

    /// Answers the tool calls of the last message when no result was saved for them: a
    /// run that was interrupted mid-step (a restart, a crash). Without this the
    /// next model request is invalid. A paused call keeps waiting for its decision.
    pub fn close_interrupted(&mut self) {
        if self.pending.is_none() {
            self.close_calls(INTERRUPTED);
        }
    }

    /// Ends a run whose task panicked, on the thread as the log has it: open calls are
    /// answered as interrupted and `reason` is an error line. A request that waits for the
    /// user keeps waiting.
    pub fn close_crashed(&mut self, reason: &str) -> Result<(), IllegalTransition> {
        if self.pending.is_none() {
            self.close_interrupted();
            if matches!(self.run.phase(), RunPhase::Idle | RunPhase::Ended) {
                // The run stopped before its first save.
                self.run.start(false);
                self.run.apply(RunEvent::Send)?;
            }
            self.run.apply(RunEvent::Interrupted)?;
            // The run ended: no item stays `in_progress`.
            TodoHelpers::rest(&mut self.todos);
        }
        self.note(&AgentEvent::Notice {
            text: format!("error: {reason}"),
        });
        Ok(())
    }

    /// Ends the pause without a decision: its open calls get `reason` as their result,
    /// the calls that already ran keep theirs. Returns the delegated children that wait
    /// for the same decision.
    pub(super) fn drop_pending(&mut self, reason: &str) -> Vec<String> {
        let Some(pending) = self.pending.take() else {
            return Vec::new();
        };
        let children = pending.waiting_children();
        self.step_results = pending.known_results();
        self.close_calls(reason);
        children
    }

    /// Answers every call of the newest assistant message that has no result: from
    /// [`Self::step_results`], else with `reason`.
    fn close_calls(&mut self, reason: &str) {
        let mut known = std::mem::take(&mut self.step_results);
        let Some(at) = self
            .messages
            .iter()
            .rposition(|m| m.role == Role::Assistant)
        else {
            return;
        };
        // A note may already wait in the user message after it.
        let answered: BTreeSet<&str> = self.messages[at + 1..]
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(Self::result_id)
            .collect();
        let mut results = Vec::new();
        for block in &self.messages[at].content {
            let ContentBlock::ToolUse { id, .. } = block else {
                continue;
            };
            if answered.contains(id.as_str()) {
                continue;
            }
            let kept = known
                .iter()
                .position(|r| Self::result_id(r) == Some(id.as_str()))
                .map(|i| known.swap_remove(i));
            results.push(kept.unwrap_or_else(|| ContentBlock::ToolResult {
                tool_use_id: id.clone(),
                content: reason.to_string(),
                is_error: true,
            }));
        }
        if results.is_empty() {
            return;
        }
        match self.messages.get_mut(at + 1) {
            // Providers want the results before any text.
            Some(tail) => {
                tail.content.splice(..0, results);
            }
            None => self.push_user_blocks(results),
        }
    }

    /// The call a tool result answers; `None` for another block.
    fn result_id(block: &ContentBlock) -> Option<&str> {
        match block {
            ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id),
            _ => None,
        }
    }

    /// True when the frontend asked to stop the current run.
    pub fn cancel_requested(&self) -> bool {
        self.cancel.as_ref().is_some_and(RunCancel::is_cancelled)
    }

    /// Context for the next model call (e.g. the findings of `/review send`), sent as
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
            .map_or_default(|tail| tail.content.iter().filter_map(Self::context_text).collect());
        (!notes.is_empty()).then(|| notes.join("\n\n"))
    }

    /// The images waiting in the unsent user turn.
    pub fn pending_images(&self) -> Vec<ImageRef> {
        let blocks = self.unsent_tail().map_or(&[][..], |tail| &tail.content);
        let image = |block: &ContentBlock| match block {
            ContentBlock::Image(image) => Some(image.clone()),
            _ => None,
        };
        blocks.iter().filter_map(image).collect()
    }

    /// Puts images back that did not reach the agent.
    pub fn add_images(&mut self, images: &[ImageRef]) {
        if !images.is_empty() {
            let blocks = images.iter().cloned().map(ContentBlock::Image);
            self.push_user_blocks(blocks.collect());
        }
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

impl AgentThread {
    /// The user's `/plan on|off`. A read-only child of a lead (`plan_locked`, #782) stays
    /// in plan mode: turning it off is refused.
    pub fn set_plan(&mut self, on: bool) -> Result<(), String> {
        if self.plan_locked && !on {
            return Err(
                "this thread was started read-only by its lead (`spawn_thread` with `plan: true`): it stays in plan mode; fork it to change files"
                    .to_string(),
            );
        }
        self.plan = on;
        Ok(())
    }
}

/// The result of a tool call whose run was interrupted (see
/// [`AgentThread::close_interrupted`]).
pub(crate) const INTERRUPTED: &str = "interrupted: the run stopped before this call finished; it may have partly run. Check its effects before repeating it.";

/// A lead's `wait_threads` call that waits (#657): what a restart needs
/// to wait again on the same threads for the time left. Never a reason to run a call again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkedWait {
    /// The `wait_threads` call; its result is still missing.
    pub call_id: String,
    /// The threads it waits on, fixed when the wait started.
    pub ids: Vec<String>,
    /// `until: all` (else `any`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
    /// When the wait started and when it times out, in ms since the Unix epoch.
    pub started_ms: u64,
    pub deadline_ms: u64,
    /// The `timeout_secs` the call asked for (for the result text).
    pub timeout_secs: u64,
}

/// Most characters of a tool input or result that [`AgentThread::note_tool`] keeps.
const LOGGED_TOOL_CHARS: usize = 4_000;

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

/// A tool step stopped at `head` until the user decides.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolStep {
    pub head: ToolCall,
    pub rest: Vec<ToolCall>,
    /// Results of the calls of this step that already ran.
    pub results: Vec<ContentBlock>,
    /// Calls of `rest` that already ran alongside `head` (disjoint `delegate` calls run
    /// at the same time): done, or waiting on their own paused child.
    pub ahead: Vec<Ahead>,
}

/// A later call of a paused step that ran at the same time as its head.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ahead {
    /// Its result, kept for its place in call order.
    Done { result: ContentBlock },
    /// Its child thread paused too; the caller asks this after the head.
    Waiting {
        call: String,
        child: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        child_call: Option<String>,
        approval: Approval,
    },
}

impl Ahead {
    /// The id of the call (in `rest`) this is for.
    pub fn call_id(&self) -> &str {
        match self {
            Self::Done {
                result: ContentBlock::ToolResult { tool_use_id, .. },
            } => tool_use_id,
            Self::Done { .. } => "",
            Self::Waiting { call, .. } => call,
        }
    }
}

/// What a paused run waits for. One kind of wait per variant, and a wait always has a
/// call: the empty and mixed states of the flat record in the thread log cannot exist.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(into = "PendingRecord", try_from = "PendingRecord")]
pub enum Pending {
    /// A model tool call waits for the user.
    Agent { step: ToolStep, approval: Approval },
    /// A delegated child thread asks; the decision resumes that thread.
    Child {
        step: ToolStep,
        approval: Approval,
        child: ChildRef,
    },
    /// A `!cmd` the user ran: after the decision its result becomes a `[command]` note
    /// and no model call follows.
    UserCommand { call: ToolCall, approval: Approval },
    /// The turn-end gate holds the turn; `call` is a placeholder for the frontends.
    TurnGate { call: ToolCall, approval: Approval },
}

/// The delegated child thread a parent's `delegate` call waits for, and which of its
/// calls asked. A parent's decision applies only while the child still asks that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildRef {
    pub id: String,
    /// The child's paused call; `None` in logs saved before it was recorded.
    pub call_id: Option<String>,
}

impl ChildRef {
    /// True when `pending` (the child's) is still the request the parent answers.
    pub(super) fn still_asks(&self, pending: &Pending, approval: &Approval) -> bool {
        pending.approval() == approval
            && self
                .call_id
                .as_ref()
                .is_none_or(|id| *id == pending.head().id)
    }
}

impl Pending {
    /// A paused tool step: `Child` when a delegated thread asks, else `Agent`.
    pub(super) fn step(step: ToolStep, approval: Approval, child: Option<ChildRef>) -> Self {
        match child {
            Some(child) => Self::Child {
                step,
                approval,
                child,
            },
            None => Self::Agent { step, approval },
        }
    }

    /// The request the user answers.
    pub fn approval(&self) -> &Approval {
        match self {
            Self::Agent { approval, .. }
            | Self::Child { approval, .. }
            | Self::UserCommand { approval, .. }
            | Self::TurnGate { approval, .. } => approval,
        }
    }

    /// The call that waits.
    pub fn head(&self) -> &ToolCall {
        match self {
            Self::Agent { step, .. } | Self::Child { step, .. } => &step.head,
            Self::UserCommand { call, .. } | Self::TurnGate { call, .. } => call,
        }
    }

    /// The results of the paused step that are already known.
    pub(super) fn known_results(&self) -> Vec<ContentBlock> {
        let (Self::Agent { step, .. } | Self::Child { step, .. }) = self else {
            return Vec::new();
        };
        let ahead = step.ahead.iter().filter_map(|a| match a {
            Ahead::Done { result } => Some(result.clone()),
            Ahead::Waiting { .. } => None,
        });
        step.results.iter().cloned().chain(ahead).collect()
    }

    /// Every delegated child whose own pause this one waits for.
    pub(super) fn waiting_children(&self) -> Vec<String> {
        let (Self::Agent { step, .. } | Self::Child { step, .. }) = self else {
            return Vec::new();
        };
        let ahead = step.ahead.iter().filter_map(|a| match a {
            Ahead::Waiting { child, .. } => Some(child.as_str()),
            Ahead::Done { .. } => None,
        });
        self.child_thread()
            .into_iter()
            .chain(ahead)
            .map(str::to_string)
            .collect()
    }

    /// The delegated child thread that asks, if any.
    pub fn child_thread(&self) -> Option<&str> {
        match self {
            Self::Child { child, .. } => Some(&child.id),
            Self::Agent { .. } | Self::UserCommand { .. } | Self::TurnGate { .. } => None,
        }
    }
}

/// The stored shape of [`Pending`], unchanged so existing thread logs open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PendingRecord {
    calls: Vec<ToolCall>,
    results: Vec<ContentBlock>,
    approval: Approval,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    child_thread: Option<String>,
    /// The child's paused call (see [`ChildRef::call_id`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    child_call: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    user_command: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    turn_gate: bool,
    /// See [`ToolStep::ahead`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ahead: Vec<Ahead>,
}

impl From<Pending> for PendingRecord {
    fn from(pending: Pending) -> Self {
        let step = |step: ToolStep| {
            let ToolStep {
                head,
                rest,
                results,
                ahead,
            } = step;
            (std::iter::once(head).chain(rest).collect(), results, ahead)
        };
        match pending {
            Pending::Agent { step: s, approval } => {
                let (calls, results, ahead) = step(s);
                Self {
                    calls,
                    results,
                    approval,
                    child_thread: None,
                    child_call: None,
                    user_command: false,
                    turn_gate: false,
                    ahead,
                }
            }
            Pending::Child {
                step: s,
                approval,
                child,
            } => {
                let (calls, results, ahead) = step(s);
                Self {
                    calls,
                    results,
                    approval,
                    child_thread: Some(child.id),
                    child_call: child.call_id,
                    user_command: false,
                    turn_gate: false,
                    ahead,
                }
            }
            Pending::UserCommand { call, approval } => Self {
                calls: vec![call],
                results: Vec::new(),
                approval,
                child_thread: None,
                child_call: None,
                user_command: true,
                turn_gate: false,
                ahead: Vec::new(),
            },
            Pending::TurnGate { call, approval } => Self {
                calls: vec![call],
                results: Vec::new(),
                approval,
                child_thread: None,
                child_call: None,
                user_command: false,
                turn_gate: true,
                ahead: Vec::new(),
            },
        }
    }
}

impl TryFrom<PendingRecord> for Pending {
    type Error = String;

    /// Refuses a record that has no call, or a `!cmd` with more than its one call.
    fn try_from(record: PendingRecord) -> Result<Self, Self::Error> {
        let PendingRecord {
            calls,
            results,
            approval,
            child_thread,
            child_call,
            user_command,
            turn_gate,
            ahead,
        } = record;
        let mut calls = calls.into_iter();
        let head = calls
            .next()
            .ok_or_else(|| "a pending record has no tool call".to_string())?;
        let rest: Vec<ToolCall> = calls.collect();
        if turn_gate {
            return if rest.is_empty()
                && results.is_empty()
                && child_thread.is_none()
                && ahead.is_empty()
            {
                Ok(Self::TurnGate {
                    call: head,
                    approval,
                })
            } else {
                Err("a turn gate record has extra calls, results or a child".to_string())
            };
        }
        if user_command {
            return if rest.is_empty()
                && results.is_empty()
                && child_thread.is_none()
                && ahead.is_empty()
            {
                Ok(Self::UserCommand {
                    call: head,
                    approval,
                })
            } else {
                Err("a `!cmd` record has extra calls, results or a child".to_string())
            };
        }
        if ahead
            .iter()
            .any(|a| !rest.iter().any(|call| call.id == a.call_id()))
        {
            return Err("a pending record has a result for a call it does not have".to_string());
        }
        let step = ToolStep {
            head,
            rest,
            results,
            ahead,
        };
        let child = child_thread.map(|id| ChildRef {
            id,
            call_id: child_call,
        });
        Ok(Self::step(step, approval, child))
    }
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

/// What the child thread of a running `delegate` call does now, for the caller's stream.
/// For display only: it is not saved, and the caller's model never gets it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildProgress {
    /// Model calls of the child's run so far (this `delegate` call or its resume).
    pub steps: usize,
    pub phase: RunPhase,
    /// The tool the child runs now.
    pub tool: Option<String>,
    /// Finished items and all items of the child's todo list (0 of 0: no list).
    pub todos_done: usize,
    pub todos_total: usize,
}

impl ChildProgress {
    pub(super) fn set_todos(&mut self, items: &[TodoItem]) {
        self.todos_total = items.len();
        self.todos_done = items
            .iter()
            .filter(|item| item.status == TodoStatus::Done)
            .count();
    }

    /// One short line (CLI, TUI): `step 3 · read_file · todo 2/5`.
    pub fn label(&self) -> String {
        let doing = match (&self.tool, self.phase) {
            (Some(tool), _) => tool.as_str(),
            (None, RunPhase::CallingModel) => "thinking",
            (None, RunPhase::RunningTools) => "running tools",
            (None, RunPhase::Paused) => "waiting for approval",
            (None, RunPhase::Finishing) => "finishing",
            (None, RunPhase::Ended) => "ended",
            (None, RunPhase::Idle) => "starting",
        };
        let todos = if self.todos_total > 0 {
            format!(" · todo {}/{}", self.todos_done, self.todos_total)
        } else {
            String::new()
        };
        format!("step {} · {doing}{todos}", self.steps)
    }
}

/// How a run call returned. Serialized into the run response with `end` as its tag
/// (`done`, `paused`, `step_limit`, `blocked`, `cancelled`) and its data beside the tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEnd {
    Done(StopReason),
    Paused(Approval),
    StepLimit,
    /// A `user_prompt_submit` hook blocked the message; nothing was sent.
    Blocked(String),
    /// The frontend cancelled the run.
    Cancelled,
}

impl RunEnd {
    /// The tag of this end in the run response.
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Done(_) => "done",
            Self::Paused(_) => "paused",
            Self::StepLimit => "step_limit",
            Self::Blocked(_) => "blocked",
            Self::Cancelled => "cancelled",
        }
    }
}

impl Serialize for RunEnd {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("end", self.tag())?;
        match self {
            Self::Done(stop) => map.serialize_entry("stop", stop)?,
            Self::Paused(approval) => map.serialize_entry("approval", approval)?,
            Self::Blocked(reason) => map.serialize_entry("reason", reason)?,
            Self::StepLimit | Self::Cancelled => {}
        }
        map.end()
    }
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
    /// True for a section of the scope context pack (`pack: spec`, `pack: edges`, …).
    #[serde(default)]
    pub pack: bool,
    /// True for a file the user pinned into this thread's prompt (`pin: <path>`).
    #[serde(default)]
    pub pin: bool,
    /// True when the user turned this part off for the thread: it is not in the prompt,
    /// and `tokens` is what it would cost.
    #[serde(default)]
    pub off: bool,
}

/// Work that goes on while the agent does not wait for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundTask {
    pub id: String,
    /// The command line, or what the agent calls it.
    pub name: String,
    pub kind: BackgroundKind,
    /// The tool call it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundKind {
    Command,
    /// A monitor, a workflow, an agent.
    Task,
}

/// Progress of a run, shaped like ACP `session/update` so an ACP frontend can map it 1:1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    /// The run took a message that the user sent while it was going on.
    UserMessage {
        text: String,
    },
    Message {
        text: String,
    },
    /// A piece of the assistant's text while the model call streams. For display only:
    /// the full text follows as `Message`, and no piece is saved or sent to the model.
    MessageDelta {
        text: String,
    },
    /// A piece of the model's reasoning (thinking) while the model call streams, when the
    /// provider shows it. For display only, like `MessageDelta`.
    ReasoningDelta {
        text: String,
    },
    /// The stream broke and the model call starts again: the pieces sent since the last
    /// `Message`, tool call or phase change are void.
    StreamReset,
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
    /// events (messages, tool calls and results) stay in its transcript; this stream gets
    /// only these events and, while the child runs, `DelegateProgress`.
    Delegated {
        tool_call_id: String,
        child_thread: String,
        component: String,
        status: DelegationStatus,
    },
    /// What the child of a running `delegate` call does now: model calls, phase, active
    /// tool, todo count. For display only: it is not saved, and the caller's model gets
    /// only the child's last message and summary line when the call ends.
    DelegateProgress {
        tool_call_id: String,
        child_thread: String,
        component: String,
        progress: ChildProgress,
    },
    /// A lead's `wait_threads` call (#657) waits on `threads` of its threads, with no
    /// model call. For display only ("waiting on N threads"): not saved; the call's
    /// result ends it.
    ThreadsWaiting {
        tool_call_id: String,
        threads: usize,
    },
    /// What the agent runs in the background now, each time that changes; empty = nothing. The
    /// run goes on while something does, and the user can write to the agent.
    Background {
        tasks: Vec<BackgroundTask>,
        /// The agent ended its turn: only these go on.
        waits: bool,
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
    /// The model replaced its plan (`propose_plan` tool); `None` = it cleared the plan.
    Proposal {
        proposal: Option<PlanProposal>,
    },
    Usage {
        usage: Usage,
        /// How long the model call took.
        #[serde(default)]
        millis: u64,
    },
    Done {
        stop: StopReason,
    },
    StepLimit {
        steps: usize,
    },
    /// The run machine took a transition: the new phase and the transition.
    Phase(RunPhaseView),
}

impl AgentEvent {
    /// `true` for the events the frontends show as a notice line: these go into the
    /// thread log. Messages and tool calls are in the messages; usage, the todo list and
    /// the plan in the state record; context receipts and permission requests are not kept.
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
            Self::Done { stop } => matches!(
                stop,
                StopReason::MaxTokens | StopReason::ContextFull | StopReason::Refusal(_)
            ),
            Self::Message { .. }
            | Self::UserMessage { .. }
            | Self::MessageDelta { .. }
            | Self::ReasoningDelta { .. }
            | Self::StreamReset
            | Self::DelegateProgress { .. }
            | Self::ThreadsWaiting { .. }
            | Self::Background { .. }
            | Self::ToolCall { .. }
            | Self::ToolResult { .. }
            | Self::PermissionRequest { .. }
            | Self::Context { .. }
            | Self::Todo { .. }
            | Self::Proposal { .. }
            | Self::Usage { .. }
            | Self::Phase(_) => false,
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
    fn run_end_is_tagged_with_its_data_beside_the_tag() {
        let done = serde_json::to_value(RunEnd::Done(StopReason::EndTurn)).unwrap();
        assert_eq!(
            done,
            serde_json::json!({ "end": "done", "stop": "end_turn" })
        );
        let cancelled = serde_json::to_value(RunEnd::Cancelled).unwrap();
        assert_eq!(cancelled, serde_json::json!({ "end": "cancelled" }));
        let blocked = serde_json::to_value(RunEnd::Blocked("no".to_string())).unwrap();
        assert_eq!(
            blocked,
            serde_json::json!({ "end": "blocked", "reason": "no" })
        );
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
