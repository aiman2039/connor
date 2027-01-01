use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};

use super::ask::{ASK_TOOL, AskHelpers, AskStep};
use super::attachments::AttachmentStore;
use super::cancel::RunCancel;
use super::checks::ChecksHelpers;
use super::delegate::{DelegateEnd, ResumeChild};
use super::grants::GrantHelpers;
use super::hooks::{HookHelpers, HookOutcome, PermissionAnswer, PermissionAsk};
use super::jobs::JobTools;
use super::limits::RunLimits;
use super::mcp::{McpStart, McpTools};
use super::permissions::PermissionMode;
use super::prompt_parts::{MESSAGE_PREFIX, MESSAGE_SUFFIX, PromptParts};
use super::proposal::ProposalHelpers;
use super::prune::PruneHelpers;
use super::run_phase::{IllegalTransition, RunEvent, RunPhase};
use super::scope_pack::ScopePack;
use super::store::ThreadSaver;
use super::thread::{
    AgentEvent, AgentThread, Ahead, ChildRef, ContextItem, Decision, Pending, RunEnd, ToolCall,
    ToolStep,
};
use super::todo::TodoHelpers;
use super::tools::{Approval, Gate, ToolContext, ToolHelpers, ToolOutcome};
use super::turn_gate::{GateInput, GateVerdict, TurnGateHelpers, TurnGateState};
use super::web_tool::WebToolHelpers;
use super::worktrees::scripts::WorktreeScriptHelpers;
use crate::config::HarnessConfig;
use crate::llm::{ContentBlock, LlmError, ModelClient, ModelDelta, ModelRequest, StopReason};
use crate::scip::ScipIndex;
use crate::scope::{HookEntry, HookEvent, META_FILE, PromptWrap, ScopeHelpers};

#[path = "runner_compact.rs"]
mod compact;
#[path = "runner_delegates.rs"]
mod delegates;
#[path = "runner_gate.rs"]
mod gate;
#[path = "runner_hooks.rs"]
mod hook_runs;
#[path = "runner_prompt.rs"]
mod prompt;
#[path = "runner_reads.rs"]
mod reads;
#[path = "runner_spawns.rs"]
mod spawns;
#[path = "runner_threads.rs"]
mod thread_tools;

use delegates::DelegateBatch;
use hook_runs::{HookedCall, JobWait};
use spawns::SpawnBatch;
use thread_tools::ThreadTools;
pub use thread_tools::{LeadBudget, LeadCall, NOTHING_TO_WAIT};

/// Replies in a row that may be cut off before the run ends.
const MAX_CUTS: usize = 5;
pub(super) const CUT_NOTE: &str = "[Connor] Your reply reached the model's output limit and was cut off; tool calls in it did not run. Go on from there. Use smaller steps, for example several small edits instead of one large file.";
pub(super) const FULL_NOTE: &str = "[Connor] Your reply filled the context window and was cut off; tool calls in it did not run. Earlier messages were summarized to make room. Go on from there.";

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Llm(#[from] LlmError),
    #[error("the thread is waiting for a permission decision")]
    AwaitingApproval,
    #[error("the thread has no pending permission request")]
    NothingPending,
    #[error("the thread has no saved `wait_threads` call to resume")]
    NothingParked,
    #[error(transparent)]
    Illegal(#[from] IllegalTransition),
}

impl AgentError {
    /// A refused transition at the start of a run call: asking at the wrong time keeps
    /// its own error; anything else is a bug in the run loop.
    fn refused(err: IllegalTransition) -> Self {
        match (err.from, err.event) {
            (RunPhase::Paused, RunEvent::Send | RunEvent::Command) => Self::AwaitingApproval,
            (_, RunEvent::Decision) => Self::NothingPending,
            _ => Self::Illegal(err),
        }
    }
}

/// Runs model turns and tools for one thread.
pub struct AgentRunner<'a> {
    pub client: &'a ModelClient,
    /// Canonical repo root.
    pub workspace_root: &'a Path,
    pub config: &'a HarnessConfig,
    pub model: &'a str,
    pub limits: RunLimits,
    /// Saves the thread during the run, after each step; `None` = the caller saves when
    /// the run ends.
    pub saver: Option<&'a ThreadSaver>,
    /// Starts and follows a lead thread's children (`spawn_thread` and the other thread
    /// tools, #657); `None` = the frontend cannot host them (`connor tui` can).
    pub threads: Option<&'a dyn super::thread_host::ThreadHost>,
}

/// Instructions for the summary that replaces compacted turns.
const SUMMARY_PROMPT: &str = "Summarize the conversation below so another engineer can continue the task without it. Keep: the goal, decisions and their reasons, files changed (paths), commands run and their results, open problems, and the next steps. Be specific and brief; use short bullet points. The system prompt (rules, the scope context pack and pinned files) stays as it is: do not repeat it.";
/// Rule files above this many estimated tokens trigger a warning: rules are re-sent every
/// turn and must leave room for the conversation. `rules.budgetTokens`
/// (`CONNOR_RULES_BUDGET_TOKENS`) sets another value.
const DEFAULT_RULES_BUDGET_TOKENS: u64 = 128_000;
/// Each compacted tool result keeps at most this many characters in the transcript.
const SUMMARY_RESULT_CHARS: usize = 2_000;
/// Added to the system prompt while the thread is in plan mode (`/plan`).
const PLAN_MODE_PROMPT: &str = "PLAN MODE is on. Read and investigate, but do not change anything: writes, `request_change`, `delegate`, `spawn_thread` (except a read-only child with `plan: true`), `prompt_thread`, MCP tools and commands that are not read-only are refused. Finish by calling `propose_plan` with the steps, the files each step touches, and how to verify; then say in one or two lines what the plan does. The user turns plan mode off to let you carry it out.";
/// Why a cancelled run stopped (see [`AgentThread::cancel`]).
/// Added after [`PLAN_MODE_PROMPT`] for a read-only child of a lead (#782).
const PLAN_LOCKED_PROMPT: &str = "Your lead started you read-only: plan mode stays on for this thread. Investigate and report what you found; do not ask to turn plan mode off.";
pub(super) const CANCELLED: &str = "cancelled by the user";

/// Where compaction cuts the history.
enum CompactCut {
    /// Before this message, the latest user prompt.
    Prompt(usize),
    /// Inside the current turn: messages before `at` (a tool-results message) go into the
    /// summary with it; `at` becomes a note that repeats `prompt`, the user's request.
    MidTurn { at: usize, prompt: String },
}

/// Where a tool step ended.
enum StepEnd {
    Finished(Vec<ContentBlock>),
    Paused(Approval),
}

/// One tool call's result, or the approval it waits for (asked by a delegated child
/// thread when `child_thread` is set).
enum CallEnd {
    Done(ContentBlock),
    NeedsApproval {
        approval: Approval,
        child: Option<ChildRef>,
    },
}

/// A paused call and the user's decision on it.
struct Ask<'a> {
    call: &'a ToolCall,
    approval: &'a Approval,
    decision: Decision,
}

/// What the end of a turn (the `turn_end` hooks, then the gate) decided for the run loop.
enum GateStep {
    Pass,
    /// The model goes on with a `[hook]` or `[gate]` note.
    Back,
    Paused(Approval),
    Cancelled,
}

/// What the hooks for one event decided: the first block wins; contexts accumulate.
/// See [`AgentRunner::preview`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptPreview {
    /// The user message as it would be sent (prefix + text + suffix).
    pub user_message: String,
    pub system: String,
    pub items: Vec<ContextItem>,
    /// The text of each of `items`, the ones turned off too.
    pub texts: Vec<String>,
    pub total_tokens: u64,
    /// The prefix and suffix around every user message, with their text.
    pub message: Vec<(ContextItem, String)>,
    /// Each `.connor.jsonc` on the scope chain that sets a prompt wrap, root first.
    pub wraps: Vec<WrapSource>,
    /// `user_prompt_submit` hooks that run on send and may block or add context.
    pub prompt_hooks: Vec<String>,
    /// The scope context pack in the system prompt (#724); empty when the repo has no
    /// component.
    pub pack: String,
    /// The tool definitions sent with every call: the built-in tools, and the lead tools
    /// on a lead thread. MCP tools are added once their servers start, so they are not
    /// listed here.
    pub tools: Vec<ToolView>,
    /// Their estimated size; not part of `total_tokens` (the system prompt).
    pub tools_tokens: u64,
}

/// One tool definition as the model gets it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolView {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub tokens: u64,
}

/// A folder's prompt wrap, for the preview.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WrapSource {
    pub folder: String,
    pub prompt: PromptWrap,
}

/// How one tool call runs: its approval gate, and whether `pre_tool` hooks still run
/// (they already ran when resuming a call that paused for approval). `resume_child`: a
/// `delegate` call whose child thread paused; the decision goes to that thread.
#[derive(Clone, Copy)]
struct CallMode<'m> {
    gate: Gate,
    pre_hooks: bool,
    resume_child: Option<ResumeChild<'m>>,
}

/// Why the hooks for one event stop what they guard.
enum HookStop {
    Blocked(String),
    /// The user cancelled before every hook answered: nobody allowed it.
    Cancelled,
}

#[derive(Default)]
struct HookVerdict {
    stop: Option<HookStop>,
    contexts: Vec<String>,
}

impl AgentRunner<'_> {
    /// Adds the user's message and runs until the model is done, needs approval, or
    /// hits the step limit.
    pub async fn send(
        &self,
        thread: &mut AgentThread,
        text: &str,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        Self::begin(thread, RunEvent::Send)?;
        // A list saved before this rule, or by an interrupted run.
        Self::rest_todos(thread, on_event);
        let first_notice = thread.notices.len();
        let hooks = self.hooks(thread, on_event);
        let Some(started) = self.start_session(thread, &hooks, on_event).await else {
            return Self::end_unsent(thread, on_event);
        };
        let verdict = self
            .fire(
                thread,
                &hooks,
                HookEvent::UserPromptSubmit,
                None,
                json!({ "prompt": text }),
                on_event,
            )
            .await;
        match verdict.stop {
            Some(HookStop::Blocked(reason)) => {
                Self::step(thread, RunEvent::HookBlock, on_event)?;
                return Ok(RunEnd::Blocked(reason));
            }
            Some(HookStop::Cancelled) => return Self::end_unsent(thread, on_event),
            None => {}
        }
        Self::step(thread, RunEvent::Send, on_event)?;
        // A message of attached images only has no text block (providers reject empty
        // text).
        let images_only = text.trim().is_empty()
            && thread.messages.last().is_some_and(|m| {
                m.role == crate::llm::Role::User
                    && m.content
                        .iter()
                        .any(|b| matches!(b, ContentBlock::Image(_)))
            });
        let mut blocks: Vec<ContentBlock> = (!images_only)
            .then(|| ContentBlock::Text {
                text: text.to_string(),
            })
            .into_iter()
            .collect();
        let contexts = started.into_iter().chain(verdict.contexts);
        blocks.extend(contexts.map(|c| ContentBlock::Text {
            text: format!("[hook] {c}"),
        }));
        thread.begin_turn();
        thread.push_user_blocks(blocks);
        // Live, the prompt hooks show after the message: place them after it.
        let at = thread.compacted_messages + thread.messages.len();
        for notice in &mut thread.notices[first_notice..] {
            notice.at = at;
        }
        let mcp = self.mcp(thread, on_event).await;
        self.drive(thread, &mcp, on_event).await
    }

    /// Applies the user's decision to the paused call, finishes the step, and continues.
    /// Prefer [`Self::decide`], which also logs the decision.
    pub async fn resume(
        &self,
        thread: &mut AgentThread,
        decision: Decision,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        Self::begin(thread, RunEvent::Decision)?;
        Self::step(thread, RunEvent::Decision, on_event)?;
        let pending = thread.pending.take().ok_or(AgentError::NothingPending)?;
        // The decision is saved before the call runs, so a restart does not ask for it (and
        // run it) again.
        thread.step_results = pending.known_results();
        self.checkpoint(thread);
        match pending {
            Pending::UserCommand { call, approval } => {
                self.finish_command(thread, call, approval, decision, on_event)
                    .await
            }
            Pending::TurnGate { approval, .. } => {
                self.decide_turn_gate(thread, approval, decision, on_event)
                    .await
            }
            Pending::Agent { step, approval } => {
                let mcp = self.mcp(thread, on_event).await;
                let ask = Ask {
                    call: &step.head,
                    approval: &approval,
                    decision,
                };
                let end = self.run_decided(thread, &mcp, ask, on_event).await;
                self.continue_step(thread, &mcp, step, end, on_event).await
            }
            Pending::Child {
                step,
                approval,
                child,
            } => {
                let mcp = self.mcp(thread, on_event).await;
                let hooks = self.hooks(thread, on_event);
                let mode = CallMode {
                    gate: Gate::Check,
                    pre_hooks: false,
                    resume_child: Some(ResumeChild {
                        child: &child,
                        approval: &approval,
                        decision: Some(decision),
                    }),
                };
                let end = self
                    .execute_call(thread, &hooks, &mcp, &step.head, mode, on_event)
                    .await;
                // The child took it; a later question must not get this answer.
                thread.pending_answer = None;
                self.continue_step(thread, &mcp, step, end, on_event).await
            }
        }
    }

    /// Finishes a paused `!cmd` by the decision; its result becomes a `[command]` note.
    async fn finish_command(
        &self,
        thread: &mut AgentThread,
        call: ToolCall,
        approval: Approval,
        decision: Decision,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        let ask = Ask {
            call: &call,
            approval: &approval,
            decision,
        };
        match self
            .run_decided(thread, &McpTools::default(), ask, on_event)
            .await
        {
            CallEnd::NeedsApproval { .. } if thread.cancel_requested() => {
                Self::end_command(thread, on_event)
            }
            CallEnd::NeedsApproval { approval, .. } => {
                let approval =
                    self.pause(thread, Pending::UserCommand { call, approval }, on_event)?;
                Ok(RunEnd::Paused(approval))
            }
            CallEnd::Done(result) => {
                let ran = decision != Decision::Deny && Self::plan_refusal(thread, &call).is_none();
                if let (ContentBlock::ToolResult { content, .. }, true) = (&result, ran) {
                    thread.add_command_note(&ToolHelpers::argv(&call.input), content);
                }
                Self::end_command(thread, on_event)
            }
        }
    }

    /// Ends a `!cmd` run: as cancelled when the user stopped the command, else done.
    fn end_command(
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        Self::rest_todos(thread, on_event);
        if thread.cancel_requested() {
            return Self::end_cancelled(thread, on_event);
        }
        Self::step(thread, RunEvent::CommandDone, on_event)?;
        Ok(RunEnd::Done(StopReason::EndTurn))
    }

    /// Ends a run the user cancelled before the hooks let its message through: the message
    /// is not kept, as when a hook blocks it.
    fn end_unsent(
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        Self::emit(
            thread,
            on_event,
            AgentEvent::Notice {
                text: "the message was not sent: its hooks did not finish".to_string(),
            },
        );
        Self::end_cancelled(thread, on_event)
    }

    /// Ends a run the frontend cancelled.
    fn end_cancelled(
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        // Every cancel ends the run, also the ones that never reach `drive`.
        Self::rest_todos(thread, on_event);
        Self::emit(
            thread,
            on_event,
            AgentEvent::Notice {
                text: CANCELLED.to_string(),
            },
        );
        Self::step(thread, RunEvent::Cancel, on_event)?;
        Ok(RunEnd::Cancelled)
    }

    /// Runs the paused call by the decision: a deny answers it without running it.
    async fn run_decided(
        &self,
        thread: &mut AgentThread,
        mcp: &McpTools,
        ask: Ask<'_>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> CallEnd {
        let Ask {
            call,
            approval,
            decision,
        } = ask;
        if decision == Decision::Deny {
            let content = ToolHelpers::denied(approval, &thread.scope);
            on_event(AgentEvent::ToolResult {
                id: call.id.clone(),
                content: content.clone(),
                is_error: true,
            });
            return CallEnd::Done(ContentBlock::ToolResult {
                tool_use_id: call.id.clone(),
                content,
                is_error: true,
            });
        }
        // A host is asked once, so any allow is remembered.
        if decision == Decision::AllowAlways || matches!(approval, Approval::Fetch { .. }) {
            Self::remember(thread, approval, on_event);
        }
        // The pre-tool hooks already ran before the pause.
        let hooks = self.hooks(thread, on_event);
        let gate = if matches!(approval, Approval::Unsandboxed { .. }) {
            Gate::Unsandboxed
        } else {
            Gate::Approved
        };
        let mode = CallMode {
            gate,
            pre_hooks: false,
            resume_child: None,
        };
        self.execute_call(thread, &hooks, mcp, call, mode, on_event)
            .await
    }

    /// The step after its paused call: pause again, or run the rest and continue.
    async fn continue_step(
        &self,
        thread: &mut AgentThread,
        mcp: &McpTools,
        step: ToolStep,
        end: CallEnd,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        let ToolStep {
            head,
            rest,
            mut results,
            ahead,
        } = step;
        match end {
            CallEnd::Done(result) => results.push(result),
            CallEnd::NeedsApproval { child, .. } if thread.cancel_requested() => {
                results.push(self.cancel_ask(&head, child, on_event));
            }
            // e.g. an approved command that the sandbox then stopped, or the next request
            // of a delegated child: ask again.
            CallEnd::NeedsApproval { approval, child } => {
                let step = ToolStep {
                    head,
                    rest,
                    results,
                    ahead,
                };
                let pending = Pending::step(step, approval, child);
                return Ok(RunEnd::Paused(self.pause(thread, pending, on_event)?));
            }
        }
        let hooks = self.hooks(thread, on_event);
        match self
            .run_calls(thread, &hooks, mcp, &rest, (results, ahead), on_event)
            .await?
        {
            StepEnd::Paused(approval) => Ok(RunEnd::Paused(approval)),
            StepEnd::Finished(results) => {
                thread.step_results.clear();
                thread.push_user_blocks(results);
                self.drive(thread, mcp, on_event).await
            }
        }
    }

    /// Saves the thread between steps; a failed save only warns (the end of the run reports
    /// it).
    fn checkpoint(&self, thread: &mut AgentThread) {
        if let Some(saver) = self.saver
            && let Err(err) = saver.save(thread)
        {
            tracing::warn!("cannot save thread {}: {err}", thread.id);
        }
    }

    /// `!cmd`: runs `argv` for the user through the gate of the agent's `run_command`
    /// (plan mode, allowlist or approval, sandbox, unsandboxed escalation, tool hooks).
    /// The result goes into the thread as a `[command]` note for the next model call; no
    /// model call is made. A command that needs approval pauses like an agent call, and
    /// [`Self::resume`] finishes it.
    pub async fn command(
        &self,
        thread: &mut AgentThread,
        argv: Vec<String>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        Self::begin(thread, RunEvent::Command)?;
        Self::rest_todos(thread, on_event);
        Self::step(thread, RunEvent::Command, on_event)?;
        let call = ToolCall {
            id: format!("cmd_{}", crate::scope::NewId::next()),
            name: "run_command".to_string(),
            input: json!({ "argv": argv }),
        };
        on_event(AgentEvent::ToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            input: call.input.clone(),
        });
        let refused = Self::plan_refusal(thread, &call).is_some();
        let hooks = self.hooks(thread, on_event);
        let mode = CallMode {
            gate: Self::command_gate(thread, &argv),
            pre_hooks: true,
            resume_child: None,
        };
        let end = self
            .execute_call(thread, &hooks, &McpTools::default(), &call, mode, on_event)
            .await;
        match end {
            CallEnd::Done(ContentBlock::ToolResult { content, .. }) if !refused => {
                thread.add_command_note(&argv, &content);
            }
            CallEnd::Done(_) => Self::emit(thread, on_event, AgentEvent::Notice {
                text:
                    "plan mode is on: `!` runs only read-only commands; /plan off allows the others"
                        .to_string(),
            }),
            CallEnd::NeedsApproval { .. } if thread.cancel_requested() => {}
            CallEnd::NeedsApproval { approval, .. } => {
                let approval =
                    self.pause(thread, Pending::UserCommand { call, approval }, on_event)?;
                return Ok(RunEnd::Paused(approval));
            }
        }
        Self::end_command(thread, on_event)
    }

    /// A saved thread whose run stopped mid-step: answers the calls left without a result,
    /// so the next model request is valid, and closes that run in the transition log.
    fn recover(thread: &mut AgentThread) -> Result<(), AgentError> {
        if !matches!(
            thread.run.phase(),
            RunPhase::CallingModel | RunPhase::RunningTools | RunPhase::Finishing
        ) {
            return Ok(());
        }
        thread.close_interrupted();
        thread.run.apply(RunEvent::Interrupted)?;
        Ok(())
    }

    /// Moves the run machine by `event` and tells the frontend the new phase.
    fn step(
        thread: &mut AgentThread,
        event: RunEvent,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<(), AgentError> {
        thread.run.apply(event)?;
        on_event(AgentEvent::Phase(thread.run.view()));
        Ok(())
    }

    /// Starts the run machine from the thread's state and checks `event` is legal.
    fn begin(thread: &mut AgentThread, event: RunEvent) -> Result<(), AgentError> {
        Self::recover(thread)?;
        // A saved `wait_threads` that the user did not resume is over: its call is
        // answered "interrupted".
        if thread.parked_wait.take().is_some() {
            thread.close_interrupted();
        }
        thread.rate_limit = None;
        // A read-only child (#782) runs in plan mode whatever the thread was set to.
        thread.plan |= thread.plan_locked;
        thread.run.start(thread.pending.is_some());
        thread
            .run
            .check(event)
            .map(|_| ())
            .map_err(AgentError::refused)
    }

    /// Why plan mode refuses `call` on this thread; `None` when plan mode is off or the
    /// call only reads.
    fn plan_refusal(thread: &AgentThread, call: &ToolCall) -> Option<String> {
        if !thread.plan && !thread.plan_locked {
            return None;
        }
        ToolHelpers::plan_refusal(&call.name, &call.input)
    }

    /// A run that is not paused works on no item when it ends: the item the model left
    /// `in_progress` goes back to `pending`, so a saved thread shows no stale step.
    fn rest_todos(thread: &mut AgentThread, on_event: &mut (dyn FnMut(AgentEvent) + Send)) {
        if TodoHelpers::rest(&mut thread.todos) {
            on_event(AgentEvent::Todo {
                items: thread.todos.clone(),
            });
        }
    }

    /// Runs the model loop to the end of the run, then lowers a step the model left
    /// `in_progress` (a paused run goes on with the same step).
    async fn drive(
        &self,
        thread: &mut AgentThread,
        mcp: &McpTools,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        let end = self.drive_loop(thread, mcp, on_event).await;
        if !matches!(end, Ok(RunEnd::Paused(_))) {
            Self::rest_todos(thread, on_event);
        }
        end
    }

    async fn drive_loop(
        &self,
        thread: &mut AgentThread,
        mcp: &McpTools,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        let mut tools = ToolHelpers::specs();
        tools.extend(mcp.specs().iter().cloned());
        tools.extend(self.thread_specs(thread));
        if thread.jobs.is_some() {
            JobTools::offer(&mut tools);
        }
        let hooks = self.hooks(thread, on_event);
        let cancel = thread.cancel.clone();
        let mut steps = 0;
        let mut cuts = 0;
        let mut first = true;
        while self.limits.max_steps == 0 || steps < self.limits.max_steps {
            let step = usize::from(!std::mem::take(&mut first));
            steps += 1;
            if thread.cancel_requested() {
                return Self::end_cancelled(thread, on_event);
            }
            // Not before the first answer to a message: that one goes first.
            let after_step = step > 0
                || thread.messages.last().is_some_and(|m| {
                    matches!(m.content.first(), Some(ContentBlock::ToolResult { .. }))
                });
            if after_step && !self.take_messages(thread, &hooks, on_event).await {
                return Self::end_cancelled(thread, on_event);
            }
            self.checkpoint(thread);
            if self.limits.compact_at_tokens > 0
                && thread.context_tokens > self.limits.compact_at_tokens
                && let Err(err) = self.relieve_context(thread, on_event).await
            {
                return Self::model_failed(thread, err, on_event);
            }
            let wrap = PromptWrap::collect(self.workspace_root, &thread.scope);
            let (system, items, sections) = self.system_prompt(thread, &wrap);
            if step == 0 {
                self.report_context(thread, items, on_event);
            }
            AttachmentStore::new(self.workspace_root).hydrate(&mut thread.messages);
            let wrap = thread.prompt_parts.message_wrap(wrap);
            let messages = Self::wrap_user_prompts(&thread.messages, &wrap);
            let request = ModelRequest {
                model: self.model,
                system: &system,
                messages: &messages,
                tools: &tools,
                max_tokens: self.limits.max_tokens,
            };
            // The pieces go to the frontend only; the thread gets the full response. A
            // cancel drops the call, which closes the stream.
            let started = std::time::Instant::now();
            let response = {
                let mut on_delta = |delta: ModelDelta| {
                    if let Some(event) = Self::stream_event(delta) {
                        on_event(event);
                    }
                };
                let call = Box::pin(self.client.stream(&request, &mut on_delta));
                RunCancel::race(cancel.as_ref(), call).await
            };
            if self.saver.is_some() {
                let first = messages
                    .iter()
                    .rposition(|m| m.role == crate::llm::Role::Assistant)
                    .map_or(0, |i| i + 1);
                let reply = response.as_ref().and_then(|r| r.as_ref().ok());
                let error = match &response {
                    None => Some("Cancelled".to_string()),
                    Some(Err(err)) => Some(err.to_string()),
                    Some(Ok(_)) => None,
                };
                crate::agent::ThreadStore::new(self.workspace_root).record_call(
                    &thread.id,
                    json!({
                        "model":self.model,"system":system,"sections":sections,"error":error,
                        "index":thread.compacted_messages+first+1,
                        "end":thread.compacted_messages+thread.messages.len()+usize::from(reply.is_some()),
                        "input":messages.iter().skip(first).map(|m|&m.content).collect::<Vec<_>>(),
                        "output":reply.map(|r|&r.message.content)
                    }),
                );
            }
            let Some(response) = response else {
                return Self::end_cancelled(thread, on_event);
            };
            let response = match response {
                Ok(response) => response,
                Err(err) => return Self::model_failed(thread, err.into(), on_event),
            };
            for text in &response.notices {
                Self::emit(thread, on_event, AgentEvent::Notice { text: text.clone() });
            }
            let u = response.usage;
            let millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            on_event(AgentEvent::Usage { usage: u, millis });
            thread.speed.add(u.output_tokens, millis);
            let provider = response.message.raw.as_ref().map(|raw| raw.provider);
            thread.usage.add(u);
            thread.context_tokens = u.all_input(provider) + u.output_tokens;
            let calls = Self::emit_turn(&response.message.content, on_event);
            thread.context_use.record(
                calls.iter().map(|c| (c.name.as_str(), &c.input)),
                thread.scope_pack.as_ref(),
            );
            let mut message = response.message;
            if matches!(
                response.stop,
                StopReason::MaxTokens | StopReason::ContextFull
            ) {
                Self::drop_cut_parts(&mut message);
                if !message.content.is_empty() {
                    thread.messages.push(message);
                }
                Self::close_unanswered(thread, &calls, &response.stop);
                cuts += 1;
                if cuts <= MAX_CUTS {
                    match self.after_cut(thread, &response.stop, on_event).await {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(err) => return Self::model_failed(thread, err, on_event),
                    }
                }
                Self::emit(
                    thread,
                    on_event,
                    AgentEvent::Done {
                        stop: response.stop.clone(),
                    },
                );
                Self::step(thread, RunEvent::EndTurn, on_event)?;
                return Ok(RunEnd::Done(response.stop));
            }
            cuts = 0;
            thread.messages.push(message);
            if response.stop != StopReason::ToolUse || calls.is_empty() {
                Self::close_unanswered(thread, &calls, &response.stop);
                if response.stop == StopReason::EndTurn && calls.is_empty() {
                    if thread.jobs.is_some() {
                        self.checkpoint(thread);
                    }
                    match self.wait_for_jobs(thread, &hooks, on_event).await {
                        JobWait::Over => {}
                        JobWait::Ended => continue,
                        JobWait::Message => {
                            // A new request of the user: the limit counts from here.
                            steps = 0;
                            continue;
                        }
                    }
                    Self::step(thread, RunEvent::Finish, on_event)?;
                    self.checkpoint(thread);
                    match self.finish_turn(thread, &hooks, on_event).await? {
                        GateStep::Pass => {}
                        GateStep::Back => {
                            Self::step(thread, RunEvent::TurnEndBlock, on_event)?;
                            continue;
                        }
                        GateStep::Paused(approval) => return Ok(RunEnd::Paused(approval)),
                        GateStep::Cancelled => return Self::end_cancelled(thread, on_event),
                    }
                }
                Self::emit(
                    thread,
                    on_event,
                    AgentEvent::Done {
                        stop: response.stop.clone(),
                    },
                );
                Self::step(thread, RunEvent::EndTurn, on_event)?;
                return Ok(RunEnd::Done(response.stop));
            }
            Self::step(thread, RunEvent::ToolUse, on_event)?;
            self.checkpoint(thread);
            match self
                .run_calls(
                    thread,
                    &hooks,
                    mcp,
                    &calls,
                    (Vec::new(), Vec::new()),
                    on_event,
                )
                .await?
            {
                StepEnd::Paused(approval) => return Ok(RunEnd::Paused(approval)),
                StepEnd::Finished(results) => thread.push_user_blocks(results),
            }
        }
        Self::emit(
            thread,
            on_event,
            AgentEvent::StepLimit {
                steps: self.limits.max_steps,
            },
        );
        if let Some(turn) = &mut thread.turn {
            turn.unchecked = true;
        }
        Self::step(thread, RunEvent::StepLimit, on_event)?;
        Ok(RunEnd::StepLimit)
    }

    /// Runs calls in order. Stops at the first one that needs approval and stores the
    /// rest of the step in `thread.pending`.
    async fn run_calls(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        mcp: &McpTools,
        calls: &[ToolCall],
        (mut results, mut ahead): (Vec<ContentBlock>, Vec<Ahead>),
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<StepEnd, AgentError> {
        let mut index = 0;
        while index < calls.len() {
            let call = &calls[index];
            // Consecutive read-only calls run at the same time.
            let reads = self.reads(thread, &calls[index..]);
            if reads > 1 {
                let batch = &calls[index..index + reads];
                results.extend(self.run_reads(thread, hooks, batch, on_event).await);
                index += reads;
                continue;
            }
            // So do consecutive `spawn_thread` calls: each child starts in its own worktree.
            let spawns = SpawnBatch::len(&calls[index..], &ahead);
            if spawns > 1 {
                let batch = &calls[index..index + spawns];
                results.extend(self.run_spawns(thread, hooks, batch, on_event).await);
                index += spawns;
                continue;
            }
            // So do consecutive `delegate` calls to components that do not overlap.
            let delegates =
                DelegateBatch::len(self.workspace_root, thread, &calls[index..], &ahead);
            if delegates > 1 {
                let batch = &calls[index..index + delegates];
                let ends = Box::pin(self.run_delegates(thread, hooks, batch, on_event)).await;
                if let Some((at, approval, child)) =
                    DelegateBatch::sort(batch, ends, &mut results, &mut ahead)
                {
                    let step = ToolStep {
                        head: batch[at].clone(),
                        rest: calls[index + at + 1..].to_vec(),
                        results,
                        ahead,
                    };
                    let pending = Pending::step(step, approval, Some(child));
                    return Ok(StepEnd::Paused(self.pause(thread, pending, on_event)?));
                }
                index += delegates;
                continue;
            }
            index += 1;
            // A call that already ran with an earlier paused one.
            let early = ahead
                .iter()
                .position(|a| a.call_id() == call.id)
                .map(|at| ahead.remove(at));
            let (waiting, approval);
            let mode = match early {
                Some(Ahead::Done { result }) => {
                    results.push(result);
                    continue;
                }
                Some(Ahead::Waiting {
                    child,
                    child_call,
                    approval: asked,
                    ..
                }) => {
                    waiting = ChildRef {
                        id: child,
                        call_id: child_call,
                    };
                    approval = asked;
                    CallMode {
                        gate: Gate::Check,
                        pre_hooks: false,
                        resume_child: Some(ResumeChild {
                            child: &waiting,
                            approval: &approval,
                            decision: None,
                        }),
                    }
                }
                None => {
                    if thread.cancel_requested() {
                        results.push(Self::finish_call(
                            call,
                            (format!("not run: {CANCELLED}"), true),
                            on_event,
                        ));
                        continue;
                    }
                    self.capture_gate_baseline(thread, call).await;
                    CallMode {
                        gate: Self::remembered_gate(thread, mcp, call),
                        pre_hooks: true,
                        resume_child: None,
                    }
                }
            };
            match Box::pin(self.execute_call(thread, hooks, mcp, call, mode, on_event)).await {
                CallEnd::Done(result) => results.push(result),
                CallEnd::NeedsApproval { child, .. } if thread.cancel_requested() => {
                    results.push(self.cancel_ask(call, child, on_event));
                }
                CallEnd::NeedsApproval { approval, child } => {
                    let step = ToolStep {
                        head: call.clone(),
                        rest: calls[index..].to_vec(),
                        results,
                        ahead,
                    };
                    let pending = Pending::step(step, approval, child);
                    return Ok(StepEnd::Paused(self.pause(thread, pending, on_event)?));
                }
            }
        }
        Self::step(thread, RunEvent::Results, on_event)?;
        Ok(StepEnd::Finished(results))
    }

    /// One tool call with its hooks: `pre_tool` may block it (the model sees why);
    /// `post_tool` may add context to the result. Hooks never bypass approvals.
    async fn execute_call(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        mcp: &McpTools,
        call: &ToolCall,
        mode: CallMode<'_>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> CallEnd {
        let CallMode {
            gate,
            pre_hooks,
            resume_child,
        } = mode;
        let (mut content, is_error, blocked) = 'run: {
            // A paused delegation still gets the user's decision.
            let plan = resume_child.is_none();
            if let Some(reason) = self
                .before_call(thread, hooks, call, (plan, pre_hooks), on_event)
                .await
            {
                break 'run (reason, true, true);
            }
            if call.name == "delegate" {
                let mut delegated = Vec::new();
                let end = self
                    .delegate(thread, call, resume_child, &mut |event: AgentEvent| {
                        // Only the notice lines are kept; child progress is display only.
                        if event.is_notice() {
                            delegated.push(event.clone());
                        }
                        on_event(event);
                    })
                    .await;
                for event in &delegated {
                    thread.note(event);
                }
                match end {
                    DelegateEnd::Paused { approval, child } => {
                        return CallEnd::NeedsApproval {
                            approval,
                            child: Some(child),
                        };
                    }
                    DelegateEnd::Done { content, is_error } => {
                        break 'run (content, is_error, false);
                    }
                }
            }
            if ThreadTools::is_tool(&call.name) {
                let (content, is_error) = self.thread_tool(thread, call, on_event).await;
                break 'run (content, is_error, false);
            }
            if call.name == ASK_TOOL {
                // A deny reaches `run_decided` and never gets here.
                match AskHelpers::step(&call.input, gate == Gate::Check, &mut thread.pending_answer)
                {
                    AskStep::Ask(approval) => {
                        return CallEnd::NeedsApproval {
                            approval,
                            child: None,
                        };
                    }
                    AskStep::Done(content, is_error) => break 'run (content, is_error, false),
                }
            }
            if call.name == "todo" {
                break 'run match TodoHelpers::parse(&call.input) {
                    Ok(items) => {
                        let content = TodoHelpers::result(&items);
                        thread.todos.clone_from(&items);
                        on_event(AgentEvent::Todo { items });
                        (content, false, false)
                    }
                    Err(reason) => (reason, true, false),
                };
            }
            if call.name == "propose_plan" {
                break 'run match ProposalHelpers::parse(&call.input) {
                    Ok(proposal) => {
                        let content = ProposalHelpers::result(proposal.as_ref());
                        let proposal =
                            ProposalHelpers::keep_positions(proposal, thread.proposal.as_ref());
                        thread.proposal.clone_from(&proposal);
                        on_event(AgentEvent::Proposal { proposal });
                        (content, false, false)
                    }
                    Err(reason) => (reason, true, false),
                };
            }
            let cancel = thread.cancel.clone();
            let mut gate = gate;
            let outcome = loop {
                let ctx = ToolContext {
                    workspace_root: self.workspace_root,
                    scope: &thread.scope,
                    thread_id: &thread.id,
                    jobs: thread.jobs.as_deref(),
                };
                let asks = self.asks_to_fetch(thread, &call.name);
                let work = async {
                    if asks {
                        let hosts = &thread.allowed_web_hosts;
                        return WebToolHelpers::run_asking(&call.input, hosts, gate).await;
                    }
                    match mcp.execute(&call.name, &call.input, gate).await {
                        Some(outcome) => outcome,
                        None => ToolHelpers::execute(&ctx, &call.name, &call.input, gate).await,
                    }
                };
                let cancelled = async {
                    match cancel.as_ref() {
                        Some(cancel) => cancel.cancelled().await,
                        None => std::future::pending().await,
                    }
                };
                // A message of the user does not stop the call: the run takes it at its next
                // step (`take_messages`), with the results of this step.
                let outcome = tokio::select! {
                    biased;
                    () = cancelled => break 'run (format!("not finished: {CANCELLED}"), true, true),
                    outcome = work => outcome,
                };
                // `permissions: auto` (#848): the call runs as if the user allowed it once,
                // and a command the sandbox then stops runs without the sandbox. A protected
                // write still asks.
                let ToolOutcome::NeedsApproval(approval) = &outcome else {
                    break outcome;
                };
                let retry = match (approval, gate) {
                    (Approval::Unsandboxed { .. }, Gate::Check | Gate::Approved) => {
                        Some(Gate::Unsandboxed)
                    }
                    (_, Gate::Check) => Some(Gate::Approved),
                    _ => None,
                };
                if let Some(next) = retry
                    && self.limits.permissions.allows(approval)
                {
                    gate = next;
                    continue;
                }
                let asked = HookedCall {
                    call,
                    approval,
                    gate,
                };
                match self.ask_hooks(thread, hooks, asked, on_event).await {
                    PermissionAnswer::Allow => gate = Gate::Approved,
                    PermissionAnswer::Deny(reason) => {
                        break 'run (format!("blocked by hook: {reason}"), true, true);
                    }
                    PermissionAnswer::Ask => break outcome,
                }
            };
            match outcome {
                ToolOutcome::NeedsApproval(approval) => {
                    return CallEnd::NeedsApproval {
                        approval,
                        child: None,
                    };
                }
                ToolOutcome::Done { content, is_error } => (content, is_error, false),
            }
        };
        JobTools::report(thread, &call.name, on_event);
        if !blocked {
            Self::note_local_rules(self.workspace_root, thread, call, &mut content, is_error);
            self.after_call(thread, hooks, call, (&mut content, is_error), on_event)
                .await;
        }
        CallEnd::Done(Self::finish_call(call, (content, is_error), on_event))
    }

    /// What stops a call before it runs: plan mode (when `plan` is set) or a `pre_tool`
    /// hook (when `pre_hooks` is set). `None` when it may run.
    async fn before_call(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        call: &ToolCall,
        (plan, pre_hooks): (bool, bool),
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Option<String> {
        if plan && let Some(reason) = Self::plan_refusal(thread, call) {
            return Some(reason);
        }
        if !pre_hooks {
            return None;
        }
        let tool = json!({ "id": call.id, "name": call.name, "input": call.input });
        let verdict = self
            .fire(
                thread,
                hooks,
                HookEvent::PreTool,
                Some(&call.name),
                json!({ "tool": tool }),
                on_event,
            )
            .await;
        verdict.stop.map(|stop| match stop {
            HookStop::Blocked(reason) => format!("blocked by hook: {reason}"),
            HookStop::Cancelled => format!("not run: {CANCELLED}"),
        })
    }

    /// Runs the `post_tool` hooks of a call that ran; their notes join its result.
    async fn after_call(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        call: &ToolCall,
        (content, is_error): (&mut String, bool),
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        let tool = json!({ "id": call.id, "name": call.name, "input": call.input });
        let payload =
            json!({ "tool": tool, "result": { "content": content, "isError": is_error } });
        let verdict = self
            .fire(
                thread,
                hooks,
                HookEvent::PostTool,
                Some(&call.name),
                payload,
                on_event,
            )
            .await;
        // The tool already ran: a cancel here only skips the notes.
        let blocked = match verdict.stop {
            Some(HookStop::Blocked(reason)) => Some(reason),
            Some(HookStop::Cancelled) | None => None,
        };
        for note in verdict.contexts.into_iter().chain(blocked) {
            content.push_str(&format!("\n[hook] {note}"));
        }
    }

    /// Sends a call's result to the caller and returns it as a block for the model.
    fn finish_call(
        call: &ToolCall,
        (content, is_error): (String, bool),
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> ContentBlock {
        on_event(AgentEvent::ToolResult {
            id: call.id.clone(),
            content: content.clone(),
            is_error,
        });
        ContentBlock::ToolResult {
            tool_use_id: call.id.clone(),
            content,
            is_error,
        }
    }

    /// The result of a call that asked while the user cancelled the run: nobody answers
    /// it, and the delegated child that waits for the answer ends too.
    fn cancel_ask(
        &self,
        call: &ToolCall,
        child: Option<ChildRef>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> ContentBlock {
        if let Some(child) = child {
            self.cancel_child(&child.id);
        }
        Self::finish_call(call, (format!("not run: {CANCELLED}"), true), on_event)
    }

    /// A model call failed: a rate limit becomes a notice and the thread's
    /// `rate_limit` (thread lists show it), then the run ends.
    fn model_failed(
        thread: &mut AgentThread,
        err: AgentError,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        if let AgentError::Llm(LlmError::RateLimited { limit, .. }) = &err {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            let text = limit.notice(now_ms);
            thread.rate_limit = Some(limit.clone());
            Self::emit(thread, on_event, AgentEvent::Notice { text });
        }
        Self::step(thread, RunEvent::ModelError, on_event)?;
        Err(err)
    }

    /// Sends `event` and keeps it for the thread log when it is a notice line.
    fn emit(
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        event: AgentEvent,
    ) {
        thread.note(&event);
        on_event(event);
    }

    /// The thread's MCP servers (started or reused); unavailable ones become notices.
    /// A new worktree's setup script runs first (once; a cancel stops it).
    async fn mcp(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> McpTools {
        let cancel = thread.cancel.clone();
        let setup = WorktreeScriptHelpers::setup(self.workspace_root);
        let setup = RunCancel::race(cancel.as_ref(), setup).await;
        for text in setup.unwrap_or_default() {
            Self::emit(thread, on_event, AgentEvent::Notice { text });
        }
        let (mcp, notices) = McpTools::start(McpStart {
            workspace_root: self.workspace_root,
            thread_id: &thread.id,
            scope: &thread.scope,
        })
        .await;
        for text in notices {
            Self::emit(thread, on_event, AgentEvent::Notice { text });
        }
        mcp
    }

    fn last_text(thread: &AgentThread) -> String {
        thread.messages.last().map_or_default(|m| {
            m.content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    /// "Allow always": widen the scope for a write, remember the argv for a command, the
    /// server and tool for an MCP call.
    fn remember(
        thread: &mut AgentThread,
        approval: &Approval,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        match approval {
            Approval::Write { path, .. } => {
                let target = path.rsplit_once('/').map_or(".", |(dir, _)| dir);
                if GrantHelpers::grant_path(thread, target) {
                    let scope = thread.scope.clone();
                    Self::emit(thread, on_event, AgentEvent::ScopeChanged { scope });
                }
            }
            Approval::Command { argv } => {
                thread.allowed_commands.insert(argv.clone());
            }
            Approval::Unsandboxed { argv, .. } => {
                thread.unsandboxed_commands.insert(argv.clone());
            }
            Approval::Mcp { server, tool, .. } => {
                thread
                    .allowed_mcp_tools
                    .insert((server.clone(), tool.clone()));
            }
            Approval::Fetch { host, .. } => {
                thread.allowed_web_hosts.insert(host.clone());
            }
            // A question is answered once; nothing to remember.
            Approval::TurnGate { .. } | Approval::Question { .. } => {}
        }
    }

    /// The gate for a call the user already allowed for this thread, else `Check`.
    fn remembered_gate(thread: &AgentThread, mcp: &McpTools, call: &ToolCall) -> Gate {
        if let Some((server, tool)) = mcp.resolve(&call.name) {
            let key = (server.to_string(), tool.to_string());
            return if thread.allowed_mcp_tools.contains(&key) {
                Gate::Approved
            } else {
                Gate::Check
            };
        }
        if call.name != "run_command" {
            return Gate::Check;
        }
        Self::command_gate(thread, &ToolHelpers::argv(&call.input))
    }

    /// The gate for a command: what "allow always" remembered for this argv, else `Check`.
    fn command_gate(thread: &AgentThread, argv: &[String]) -> Gate {
        if thread.unsandboxed_commands.contains(argv) {
            Gate::Unsandboxed
        } else if thread.allowed_commands.contains(argv) {
            Gate::Approved
        } else {
            Gate::Check
        }
    }

    /// The frontend event for a piece of a streamed model call; an empty piece gives none.
    fn stream_event(delta: ModelDelta) -> Option<AgentEvent> {
        match delta {
            ModelDelta::Text(text) => {
                (!text.is_empty()).then_some(AgentEvent::MessageDelta { text })
            }
            ModelDelta::Reasoning(text) => {
                (!text.is_empty()).then_some(AgentEvent::ReasoningDelta { text })
            }
            ModelDelta::Reset => Some(AgentEvent::StreamReset),
        }
    }

    /// Emits the assistant's text and tool calls; returns the calls.
    fn emit_turn(
        content: &[ContentBlock],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Vec<ToolCall> {
        let mut calls = Vec::new();
        for block in content {
            match block {
                ContentBlock::Text { text } if !text.trim().is_empty() => {
                    on_event(AgentEvent::Message { text: text.clone() });
                }
                ContentBlock::ToolUse { id, name, input } => {
                    on_event(AgentEvent::ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    });
                    calls.push(ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    });
                }
                _ => {}
            }
        }
        calls
    }

    /// A reply that was cut off goes back as plain blocks: its raw turn can end in a
    /// thinking block without a signature or half a tool input, which a provider refuses.
    fn drop_cut_parts(message: &mut crate::llm::Message) {
        message.raw = None;
        message
            .content
            .retain(|b| !matches!(b, ContentBlock::Text { text } if text.trim().is_empty()));
    }

    /// A turn that ended with tool calls it will not run (e.g. `max_tokens`) still needs a
    /// result per call, or the next request is invalid.
    fn close_unanswered(thread: &mut AgentThread, calls: &[ToolCall], stop: &StopReason) {
        if calls.is_empty() {
            return;
        }
        let reason = format!("not run: the turn ended ({stop:?})");
        thread.push_user_blocks(
            calls
                .iter()
                .map(|call| ContentBlock::ToolResult {
                    tool_use_id: call.id.clone(),
                    content: reason.clone(),
                    is_error: true,
                })
                .collect(),
        );
    }

    /// Replaces older history with a model-written summary (merged with any earlier
    /// summary): the turns before the latest user prompt, or, when the current turn is the
    /// whole history, its earlier tool steps (see [`CompactCut::MidTurn`]). Tool calls and
    /// their results stay paired. `focus` (e.g. "keep the API decisions") tells the summary
    /// what to keep in detail. Returns `false` when there is nothing to compact.
    pub async fn compact(
        &self,
        thread: &mut AgentThread,
        focus: Option<&str>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<bool, AgentError> {
        if thread.pending.is_some() {
            return Err(AgentError::AwaitingApproval);
        }
        Self::rest_todos(thread, on_event);
        Self::recover(thread)?;
        let Some(cut) = Self::compact_cut(thread) else {
            Self::emit(
                thread,
                on_event,
                AgentEvent::Notice {
                    text: "nothing to compact: the latest prompt is the first message".to_string(),
                },
            );
            return Ok(false);
        };
        let compacted = self.compact_at(thread, focus, &cut, on_event).await?;
        if !compacted {
            Self::emit(
                thread,
                on_event,
                AgentEvent::Notice {
                    text: CANCELLED.to_string(),
                },
            );
        }
        Ok(compacted)
    }

    /// What sending `text` would put in front of the model now: the system prompt with
    /// its parts, and the user message with the prompt wrap. Calls no model and changes
    /// nothing. `user_prompt_submit` hooks are not run (they may have side effects).
    pub fn preview(workspace_root: &Path, thread: &AgentThread, text: &str) -> PromptPreview {
        let wrap = PromptWrap::collect(workspace_root, &thread.scope);
        let mut probe = thread.clone();
        let (items, texts) = Self::system_parts(workspace_root, &mut probe, &wrap);
        let (system, _) = Self::build_system(workspace_root, &mut probe, &wrap);
        let message = Self::message_parts(thread, &wrap);
        let wrap = thread.prompt_parts.message_wrap(wrap);
        let total_tokens = Self::sent_tokens(&items);
        let (hooks, _) = HookHelpers::collect(workspace_root, &thread.scope);
        let mut specs = ToolHelpers::specs();
        if LeadCall::lead_header(workspace_root, &thread.id).is_ok() {
            specs.extend(ThreadTools::specs());
        }
        let tools: Vec<ToolView> = specs
            .into_iter()
            .map(|spec| {
                let sent = json!({ "name": spec.name, "description": spec.description, "input_schema": spec.input_schema });
                ToolView {
                    tokens: Self::estimate_tokens(&sent.to_string()),
                    name: spec.name,
                    description: spec.description,
                    input_schema: spec.input_schema,
                }
            })
            .collect();
        let tools_tokens = tools.iter().map(|t| t.tokens).sum();
        PromptPreview {
            user_message: wrap.wrap_user(text),
            system,
            items,
            texts,
            total_tokens,
            message,
            wraps: PromptWrap::sources(workspace_root, &thread.scope)
                .into_iter()
                .map(|(folder, prompt)| WrapSource { folder, prompt })
                .collect(),
            prompt_hooks: hooks
                .iter()
                .filter(|h| h.event == HookEvent::UserPromptSubmit)
                .map(|h| h.command.join(" "))
                .collect(),
            pack: probe.scope_pack.as_ref().map_or_default(ScopePack::text),
            tools,
            tools_tokens,
        }
    }
}

#[cfg(test)]
#[path = "runner_test.rs"]
mod tests;
