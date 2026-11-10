use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};

use super::attachments::AttachmentStore;
use super::cancel::RunCancel;
use super::checks::ChecksHelpers;
use super::delegate::{DelegateEnd, ResumeChild};
use super::grants::GrantHelpers;
use super::hooks::{HookHelpers, HookOutcome};
use super::limits::RunLimits;
use super::mcp::{McpStart, McpTools};
use super::prune::{KEEP_STEPS, PruneHelpers};
use super::run_phase::{IllegalTransition, RunEvent, RunPhase};
use super::store::ThreadSaver;
use super::thread::{
    AgentEvent, AgentThread, ChildRef, ContextItem, Decision, Pending, RunEnd, ToolCall, ToolStep,
};
use super::todo::TodoHelpers;
use super::tools::{Approval, Gate, ToolContext, ToolHelpers, ToolOutcome};
use super::turn_gate::{GateInput, GateVerdict, TurnGateHelpers, TurnGateState};
use super::worktrees::scripts::WorktreeScriptHelpers;
use crate::config::{ConfigHelpers, HarnessConfig};
use crate::llm::{ContentBlock, LlmError, ModelClient, ModelRequest, StopReason};
use crate::scip::ScipIndex;
use crate::scope::{HookEntry, HookEvent, META_FILE, PromptWrap, ScopeHelpers};

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Llm(#[from] LlmError),
    #[error("the thread is waiting for a permission decision")]
    AwaitingApproval,
    #[error("the thread has no pending permission request")]
    NothingPending,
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
}

/// Instructions for the summary that replaces compacted turns.
const SUMMARY_PROMPT: &str = "Summarize the conversation below so another engineer can continue the task without it. Keep: the goal, decisions and their reasons, files changed (paths), commands run and their results, open problems, and the next steps. Be specific and brief; use short bullet points.";
/// Rule files above this many estimated tokens trigger a warning: rules are re-sent every
/// turn and must leave room for the conversation.
const RULES_BUDGET_TOKENS: u64 = 32_000;
/// Each compacted tool result keeps at most this many characters in the transcript.
const SUMMARY_RESULT_CHARS: usize = 2_000;
/// Added to the system prompt while the thread is in plan mode (`/plan`).
const PLAN_MODE_PROMPT: &str = "PLAN MODE is on. Read and investigate, but do not change anything: writes, `request_change`, `delegate`, MCP tools and commands that are not read-only are refused. Finish with a plan: the steps, the files to change, and how to verify. The user turns plan mode off to let you carry it out.";
/// Why a cancelled run stopped (see [`AgentThread::cancel`]).
const CANCELLED: &str = "cancelled by the user";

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

/// What the turn-end gate decided for the run loop.
enum GateStep {
    Pass,
    /// The model goes on with a `[gate]` note.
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
    pub total_tokens: u64,
    /// Each `.connor.jsonc` on the scope chain that sets a prompt wrap, root first.
    pub wraps: Vec<WrapSource>,
    /// `user_prompt_submit` hooks that run on send and may block or add context.
    pub prompt_hooks: Vec<String>,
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

#[derive(Default)]
struct HookVerdict {
    block: Option<String>,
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
        thread.turn_gate = None;
        let first_notice = thread.notices.len();
        let hooks = self.hooks(thread, on_event);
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
        if let Some(reason) = verdict.block {
            Self::step(thread, RunEvent::HookBlock, on_event)?;
            return Ok(RunEnd::Blocked(reason));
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
        blocks.extend(verdict.contexts.into_iter().map(|c| ContentBlock::Text {
            text: format!("[hook] {c}"),
        }));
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
                        decision,
                    }),
                };
                let end = self
                    .execute_call(thread, &hooks, &mcp, &step.head, mode, on_event)
                    .await;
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
            CallEnd::NeedsApproval { approval, .. } => {
                let approval =
                    Self::pause(thread, Pending::UserCommand { call, approval }, on_event)?;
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
        if thread.cancel_requested() {
            return Self::end_cancelled(thread, on_event);
        }
        Self::step(thread, RunEvent::CommandDone, on_event)?;
        Ok(RunEnd::Done(StopReason::EndTurn))
    }

    /// Ends a run the frontend cancelled.
    fn end_cancelled(
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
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
        if decision == Decision::AllowAlways {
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
        } = step;
        match end {
            CallEnd::Done(result) => results.push(result),
            // e.g. an approved command that the sandbox then stopped, or the next request
            // of a delegated child: ask again.
            CallEnd::NeedsApproval { approval, child } => {
                let step = ToolStep {
                    head,
                    rest,
                    results,
                };
                let pending = Pending::step(step, approval, child);
                return Ok(RunEnd::Paused(Self::pause(thread, pending, on_event)?));
            }
        }
        let hooks = self.hooks(thread, on_event);
        match self
            .run_calls(thread, &hooks, mcp, &rest, results, on_event)
            .await?
        {
            StepEnd::Paused(approval) => Ok(RunEnd::Paused(approval)),
            StepEnd::Finished(results) => {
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

    /// Stores what the run waits for, tells the frontend, and returns the request.
    fn pause(
        thread: &mut AgentThread,
        pending: Pending,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<Approval, AgentError> {
        let approval = pending.approval().clone();
        on_event(AgentEvent::PermissionRequest {
            tool_call_id: pending.head().id.clone(),
            approval: approval.clone(),
            child_thread: pending.child_thread().map(str::to_string),
        });
        Self::step(thread, RunEvent::NeedsApproval, on_event)?;
        thread.pending = Some(pending);
        Ok(approval)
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
        Self::step(thread, RunEvent::Command, on_event)?;
        let call = ToolCall {
            id: format!("cmd_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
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
            CallEnd::NeedsApproval { approval, .. } => {
                let approval =
                    Self::pause(thread, Pending::UserCommand { call, approval }, on_event)?;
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
            RunPhase::CallingModel | RunPhase::RunningTools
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
        if !thread.plan {
            return None;
        }
        ToolHelpers::plan_refusal(&call.name, &call.input)
    }

    async fn drive(
        &self,
        thread: &mut AgentThread,
        mcp: &McpTools,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        let mut tools = ToolHelpers::specs();
        tools.extend(mcp.specs().iter().cloned());
        let hooks = self.hooks(thread, on_event);
        let cancel = thread.cancel.clone();
        for step in 0..self.limits.max_steps {
            if thread.cancel_requested() {
                return Self::end_cancelled(thread, on_event);
            }
            self.checkpoint(thread);
            if self.limits.compact_at_tokens > 0
                && thread.context_tokens > self.limits.compact_at_tokens
                && let Err(err) = self.relieve_context(thread, on_event).await
            {
                Self::step(thread, RunEvent::ModelError, on_event)?;
                return Err(err);
            }
            let wrap = PromptWrap::collect(self.workspace_root, &thread.scope);
            let (system, items) = self.system_prompt(thread, &wrap);
            if step == 0 {
                Self::report_context(thread, items, on_event);
            }
            AttachmentStore::new(self.workspace_root).hydrate(&mut thread.messages);
            let messages = Self::wrap_user_prompts(&thread.messages, &wrap);
            let request = ModelRequest {
                model: self.model,
                system: &system,
                messages: &messages,
                tools: &tools,
                max_tokens: self.limits.max_tokens,
            };
            let call = Box::pin(self.client.complete(&request));
            let Some(response) = RunCancel::race(cancel.as_ref(), call).await else {
                return Self::end_cancelled(thread, on_event);
            };
            let response = match response {
                Ok(response) => response,
                Err(err) => {
                    Self::step(thread, RunEvent::ModelError, on_event)?;
                    return Err(err.into());
                }
            };
            for text in &response.notices {
                Self::emit(thread, on_event, AgentEvent::Notice { text: text.clone() });
            }
            on_event(AgentEvent::Usage {
                usage: response.usage,
            });
            let u = response.usage;
            thread.usage.add(u);
            thread.context_tokens = u.all_input() + u.output_tokens;
            let calls = Self::emit_turn(&response.message.content, on_event);
            thread.messages.push(response.message);
            if response.stop != StopReason::ToolUse || calls.is_empty() {
                Self::close_unanswered(thread, &calls, &response.stop);
                if response.stop == StopReason::EndTurn && calls.is_empty() {
                    let last = Self::last_text(thread);
                    let verdict = self
                        .fire(
                            thread,
                            &hooks,
                            HookEvent::TurnEnd,
                            None,
                            json!({ "lastMessage": last }),
                            on_event,
                        )
                        .await;
                    if let Some(reason) = verdict.block {
                        thread.push_user_blocks(vec![ContentBlock::Text {
                            text: format!("[hook] {reason}"),
                        }]);
                        Self::step(thread, RunEvent::TurnEndBlock, on_event)?;
                        continue;
                    }
                    match self.turn_gate(thread, on_event).await? {
                        GateStep::Pass => {}
                        GateStep::Back => {
                            Self::step(thread, RunEvent::TurnEndBlock, on_event)?;
                            continue;
                        }
                        GateStep::Paused(approval) => return Ok(RunEnd::Paused(approval)),
                        GateStep::Cancelled => return Self::end_cancelled(thread, on_event),
                    }
                    self.run_checks(thread, on_event).await;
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
                .run_calls(thread, &hooks, mcp, &calls, Vec::new(), on_event)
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
        mut results: Vec<ContentBlock>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<StepEnd, AgentError> {
        for (index, call) in calls.iter().enumerate() {
            if thread.cancel_requested() {
                let content = format!("not run: {CANCELLED}");
                on_event(AgentEvent::ToolResult {
                    id: call.id.clone(),
                    content: content.clone(),
                    is_error: true,
                });
                results.push(ContentBlock::ToolResult {
                    tool_use_id: call.id.clone(),
                    content,
                    is_error: true,
                });
                continue;
            }
            self.capture_gate_baseline(thread, call).await;
            let gate = Self::remembered_gate(thread, mcp, call);
            match self
                .execute_call(
                    thread,
                    hooks,
                    mcp,
                    call,
                    CallMode {
                        gate,
                        pre_hooks: true,
                        resume_child: None,
                    },
                    on_event,
                )
                .await
            {
                CallEnd::Done(result) => results.push(result),
                CallEnd::NeedsApproval { approval, child } => {
                    let step = ToolStep {
                        head: call.clone(),
                        rest: calls[index + 1..].to_vec(),
                        results,
                    };
                    let pending = Pending::step(step, approval, child);
                    return Ok(StepEnd::Paused(Self::pause(thread, pending, on_event)?));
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
        let tool = json!({ "id": call.id, "name": call.name, "input": call.input });
        let (mut content, is_error, blocked) = 'run: {
            // A paused delegation still gets the user's decision.
            if resume_child.is_none()
                && let Some(reason) = Self::plan_refusal(thread, call)
            {
                break 'run (reason, true, true);
            }
            if pre_hooks {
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
                if let Some(reason) = verdict.block {
                    break 'run (format!("blocked by hook: {reason}"), true, true);
                }
            }
            if call.name == "delegate" {
                let mut delegated = Vec::new();
                let end = self
                    .delegate(thread, call, resume_child, &mut |event: AgentEvent| {
                        delegated.push(event.clone());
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
            let ctx = ToolContext {
                workspace_root: self.workspace_root,
                scope: &thread.scope,
                thread_id: &thread.id,
            };
            let cancel = thread.cancel.clone();
            let work = async {
                match mcp.execute(&call.name, &call.input, gate).await {
                    Some(outcome) => outcome,
                    None => ToolHelpers::execute(&ctx, &call.name, &call.input, gate).await,
                }
            };
            let Some(outcome) = RunCancel::race(cancel.as_ref(), work).await else {
                break 'run (format!("not finished: {CANCELLED}"), true, true);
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
        if !blocked {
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
            for note in verdict.contexts.into_iter().chain(verdict.block) {
                content.push_str(&format!("\n[hook] {note}"));
            }
        }
        on_event(AgentEvent::ToolResult {
            id: call.id.clone(),
            content: content.clone(),
            is_error,
        });
        CallEnd::Done(ContentBlock::ToolResult {
            tool_use_id: call.id.clone(),
            content,
            is_error,
        })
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

    /// Runs the `checks` of every component this turn wrote into. Failures are queued as
    /// a `[check]` note at the start of the next user turn; the run still ends.
    async fn run_checks(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        let touched = ChecksHelpers::touched(thread);
        if touched.is_empty() {
            return;
        }
        let (checks, warnings) = ChecksHelpers::for_paths(self.workspace_root, &touched);
        for text in warnings {
            Self::emit(thread, on_event, AgentEvent::Notice { text });
        }
        let mut runs = Vec::new();
        let cancel = thread.cancel.clone();
        'checks: for (component, list) in &checks {
            for check in list {
                let work = ChecksHelpers::run(self.workspace_root, component, check);
                let Some(run) = RunCancel::race(cancel.as_ref(), work).await else {
                    break 'checks;
                };
                Self::emit(thread, on_event, AgentEvent::Check { run: run.clone() });
                runs.push(run);
            }
        }
        let failed: Vec<_> = runs.iter().filter(|r| !r.ok).collect();
        if !failed.is_empty() {
            thread.push_user_blocks(vec![ContentBlock::Text {
                text: ChecksHelpers::note(&failed),
            }]);
        }
    }

    /// The gate's baseline for this turn, taken once, before the first call that can
    /// change files. A cancelled run keeps no baseline; its turn never reaches the gate.
    async fn capture_gate_baseline(&self, thread: &mut AgentThread, call: &ToolCall) {
        if thread.turn_gate.is_some()
            || thread.plan
            || !TurnGateHelpers::may_change_files(call)
            || !TurnGateHelpers::state(self.workspace_root).is_on()
        {
            return;
        }
        let root = self.workspace_root.to_path_buf();
        let scip = ScipIndex::new();
        let work = tokio::task::spawn_blocking(move || TurnGateHelpers::baseline(&root, &scip));
        let Some(joined) = RunCancel::race(thread.cancel.clone().as_ref(), work).await else {
            return;
        };
        thread.turn_gate = Some(TurnGateState {
            baseline: joined.ok().flatten(),
            sent_back: 0,
        });
    }

    /// The turn-end gate: passes, sends the model back, or pauses for the user. Runs only
    /// when a call that can change files ran this turn.
    async fn turn_gate(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<GateStep, AgentError> {
        let Some(state) = thread.turn_gate.clone() else {
            return Ok(GateStep::Pass);
        };
        let touched = TurnGateHelpers::touched(self.workspace_root, thread);
        if touched.is_empty() {
            return Ok(GateStep::Pass);
        }
        let input = GateInput {
            workspace_root: self.workspace_root.to_path_buf(),
            scip: ScipIndex::new(),
            touched,
            baseline: state.baseline.clone(),
        };
        let work = tokio::task::spawn_blocking(move || TurnGateHelpers::evaluate(input));
        let Some(joined) = RunCancel::race(thread.cancel.clone().as_ref(), work).await else {
            return Ok(GateStep::Cancelled);
        };
        let verdict = joined.unwrap_or_else(|err| {
            GateVerdict::Unverified(format!("the check stopped early: {err}"))
        });
        match verdict {
            GateVerdict::Pass => Ok(GateStep::Pass),
            GateVerdict::Findings(findings) if TurnGateHelpers::may_send_back(&state) => {
                Self::send_back(thread, &findings, on_event);
                Ok(GateStep::Back)
            }
            GateVerdict::Findings(findings) => {
                let reason = TurnGateHelpers::list(&findings);
                Self::pause_turn_gate(thread, reason, on_event).map(GateStep::Paused)
            }
            GateVerdict::Unverified(reason) => {
                Self::pause_turn_gate(thread, reason, on_event).map(GateStep::Paused)
            }
        }
    }

    /// Sends the model back with the findings, counted against the send-back limit.
    fn send_back(
        thread: &mut AgentThread,
        findings: &[String],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        if let Some(state) = thread.turn_gate.as_mut() {
            state.sent_back += 1;
        }
        Self::emit(
            thread,
            on_event,
            AgentEvent::Notice {
                text: format!(
                    "turn-end gate: {} new finding(s) in the changed components; the model goes on",
                    findings.len()
                ),
            },
        );
        thread.push_user_blocks(vec![ContentBlock::Text {
            text: TurnGateHelpers::note(&TurnGateHelpers::list(findings)),
        }]);
    }

    /// Holds the turn until the user overrides the gate or sends the model back.
    fn pause_turn_gate(
        thread: &mut AgentThread,
        reason: String,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<Approval, AgentError> {
        let call = ToolCall {
            id: format!("gate_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            name: "turn_gate".to_string(),
            input: json!({}),
        };
        let approval = Approval::TurnGate { reason };
        Self::pause(thread, Pending::TurnGate { call, approval }, on_event)
    }

    /// The user's answer to a held turn: an allow overrides the gate and ends the turn; a
    /// deny sends the model back with the findings.
    async fn decide_turn_gate(
        &self,
        thread: &mut AgentThread,
        approval: Approval,
        decision: Decision,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        if decision == Decision::Deny {
            let Approval::TurnGate { reason } = approval else {
                return Err(AgentError::NothingPending);
            };
            thread.push_user_blocks(vec![ContentBlock::Text {
                text: TurnGateHelpers::note(&reason),
            }]);
            Self::step(thread, RunEvent::Results, on_event)?;
            let mcp = self.mcp(thread, on_event).await;
            return self.drive(thread, &mcp, on_event).await;
        }
        Self::emit(
            thread,
            on_event,
            AgentEvent::Notice {
                text: "turn-end gate overridden by the user".to_string(),
            },
        );
        Self::step(thread, RunEvent::GateOverride, on_event)?;
        self.run_checks(thread, on_event).await;
        Self::emit(
            thread,
            on_event,
            AgentEvent::Done {
                stop: StopReason::EndTurn,
            },
        );
        Ok(RunEnd::Done(StopReason::EndTurn))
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

    /// Hooks for the thread's current scope; unreadable `.connor.jsonc` files become notices.
    fn hooks(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Vec<HookEntry> {
        let (hooks, warnings) = HookHelpers::collect(self.workspace_root, &thread.scope);
        for text in warnings {
            Self::emit(thread, on_event, AgentEvent::Notice { text });
        }
        hooks
    }

    /// Runs the matching hooks in order until one blocks.
    async fn fire(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        event: HookEvent,
        tool: Option<&str>,
        extra: Value,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> HookVerdict {
        let mut payload =
            json!({ "threadId": thread.id, "scope": thread.scope, "goal": thread.goal });
        if let (Some(map), Value::Object(extra)) = (payload.as_object_mut(), extra) {
            map.extend(extra);
        }
        let mut verdict = HookVerdict::default();
        let cancel = thread.cancel.clone();
        for hook in HookHelpers::matching(hooks, event, tool) {
            let command = hook.command.join(" ");
            let work = HookHelpers::run(self.workspace_root, hook, &payload);
            let Some(result) = RunCancel::race(cancel.as_ref(), work).await else {
                break;
            };
            let (outcome, text) = match result {
                HookOutcome::Continue { context: None } => continue,
                HookOutcome::Continue { context: Some(c) } => {
                    verdict.contexts.push(c.clone());
                    ("context", c)
                }
                HookOutcome::Block { reason } => {
                    verdict.block = Some(reason.clone());
                    ("block", reason)
                }
                HookOutcome::Failed { reason } => ("failed", reason),
            };
            Self::emit(
                thread,
                on_event,
                AgentEvent::Hook {
                    event,
                    command,
                    outcome: outcome.to_string(),
                    text: Some(text),
                },
            );
            if verdict.block.is_some() {
                break;
            }
        }
        verdict
    }

    fn last_text(thread: &AgentThread) -> String {
        thread
            .messages
            .last()
            .map(|m| {
                m.content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    /// Over the threshold: prune old tool results of the current turn first (no model
    /// call), then compact when the estimate is still over.
    async fn relieve_context(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<(), AgentError> {
        Self::prune(thread, self.limits.compact_at_tokens * 7 / 10, on_event);
        if thread.context_tokens > self.limits.compact_at_tokens
            && let Some(cut) = Self::compact_cut(thread)
        {
            self.compact_at(thread, None, &cut, on_event).await?;
        }
        Ok(())
    }

    /// Shortens old tool results of the current turn until the estimated context is under
    /// `target_tokens`, and records the edits for the store.
    fn prune(
        thread: &mut AgentThread,
        target_tokens: u64,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        let need_chars = thread.context_tokens.saturating_sub(target_tokens) * 4;
        let report = PruneHelpers::prune(&mut thread.messages, KEEP_STEPS, need_chars as usize);
        if report.results == 0 {
            return;
        }
        for &index in &report.messages {
            thread.rewritten_messages.insert(
                thread.compacted_messages + index,
                thread.messages[index].content.clone(),
            );
        }
        let removed = (report.chars_before - report.chars_after) as u64;
        thread.context_tokens = thread.context_tokens.saturating_sub(removed / 4);
        Self::emit(
            thread,
            on_event,
            AgentEvent::Pruned {
                results: report.results,
                chars_before: report.chars_before,
                chars_after: report.chars_after,
            },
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

    /// Compacts at `cut`; `false` when the run was cancelled before the summary came back.
    async fn compact_at(
        &self,
        thread: &mut AgentThread,
        focus: Option<&str>,
        cut: &CompactCut,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<bool, AgentError> {
        let tokens_before = Self::history_tokens(thread);
        let Some(summary) = self.summarize(thread, focus, cut).await? else {
            return Ok(false);
        };
        let removed_messages = Self::apply_cut(thread, cut);
        thread.summary = Some(summary.clone());
        thread.context_tokens = 0;
        let tokens_after = Self::history_tokens(thread);
        Self::emit(
            thread,
            on_event,
            AgentEvent::Compacted {
                summary,
                removed_messages,
                tokens_before,
                tokens_after,
            },
        );
        Ok(true)
    }

    /// Asks the model for the summary of the messages `cut` removes; `None` when the run
    /// was cancelled first.
    async fn summarize(
        &self,
        thread: &mut AgentThread,
        focus: Option<&str>,
        cut: &CompactCut,
    ) -> Result<Option<String>, AgentError> {
        let (removed, mid_turn) = match cut {
            CompactCut::Prompt(at) => (&thread.messages[..*at], String::new()),
            CompactCut::MidTurn { at, prompt } => (
                &thread.messages[..=*at],
                format!(
                    "\n\nThe cut is in the middle of the current turn: the conversation ends with earlier tool steps of a task that is still running. Keep what they found and changed. The user's latest prompt, verbatim:\n<prompt>\n{prompt}\n</prompt>"
                ),
            ),
        };
        let transcript = Self::transcript(thread.summary.as_deref(), removed);
        let request = crate::llm::Message {
            role: crate::llm::Role::User,
            content: vec![ContentBlock::Text {
                text: format!(
                    "{}{mid_turn}\n\n<conversation>\n{transcript}\n</conversation>",
                    Self::summary_prompt(focus)
                ),
            }],
            raw: None,
        };
        let cancel = thread.cancel.clone();
        let ask = ModelRequest {
            model: self.model,
            system: "You write concise engineering handoff summaries.",
            messages: std::slice::from_ref(&request),
            tools: &[],
            max_tokens: 4_000,
        };
        let call = Box::pin(self.client.complete(&ask));
        let Some(response) = RunCancel::race(cancel.as_ref(), call).await else {
            return Ok(None);
        };
        let response = response?;
        thread.usage.add(response.usage);
        let summary: String = response
            .message
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(Some(summary.trim().to_string()))
    }

    /// Drops the messages `cut` removes; returns how many. A mid-turn cut replaces the
    /// tool results at the cut with a user note that repeats the prompt, so the history
    /// still starts with a user message and every tool result keeps its call.
    fn apply_cut(thread: &mut AgentThread, cut: &CompactCut) -> usize {
        let at = match cut {
            CompactCut::Prompt(at) => *at,
            CompactCut::MidTurn { at, prompt } => {
                let note = PruneHelpers::mid_turn_note(prompt);
                thread
                    .rewritten_messages
                    .insert(thread.compacted_messages + at, note.clone());
                thread.messages[*at].content = note;
                *at
            }
        };
        thread.messages.drain(..at);
        thread.compacted_messages += at;
        let first = thread.compacted_messages;
        thread.rewritten_messages.retain(|&index, _| index >= first);
        at
    }

    /// The summary instructions, with the user's focus when given.
    fn summary_prompt(focus: Option<&str>) -> String {
        match focus.map(str::trim).filter(|f| !f.is_empty()) {
            Some(focus) => format!(
                "{SUMMARY_PROMPT}\n\nFOCUS (from the user): {focus}\nKeep everything about this focus in detail; shorten the rest."
            ),
            None => SUMMARY_PROMPT.to_string(),
        }
    }

    /// Estimated tokens of the summary and the history (what compaction makes smaller).
    fn history_tokens(thread: &AgentThread) -> u64 {
        Self::estimate_tokens(&Self::transcript(
            thread.summary.as_deref(),
            &thread.messages,
        ))
    }

    /// Where compaction cuts: at the latest user prompt when turns come before it, else
    /// at a finished tool step inside the current turn that leaves the last
    /// [`KEEP_STEPS`] steps. `None` = nothing to compact.
    fn compact_cut(thread: &AgentThread) -> Option<CompactCut> {
        match PruneHelpers::latest_prompt(&thread.messages) {
            Some(at) if at > 0 => Some(CompactCut::Prompt(at)),
            _ => PruneHelpers::mid_turn_cut(&thread.messages, KEEP_STEPS).map(|at| {
                CompactCut::MidTurn {
                    at,
                    prompt: PruneHelpers::turn_prompt(&thread.messages),
                }
            }),
        }
    }

    /// Plain-text rendering of messages for the summarizer (no provider raw items).
    fn transcript(previous: Option<&str>, messages: &[crate::llm::Message]) -> String {
        let mut out = String::new();
        if let Some(previous) = previous {
            out.push_str(&format!("[Earlier summary]\n{previous}\n\n"));
        }
        for message in messages {
            let who = match message.role {
                crate::llm::Role::User => "User",
                crate::llm::Role::Assistant => "Assistant",
            };
            for block in &message.content {
                match block {
                    ContentBlock::Text { text } => out.push_str(&format!("{who}: {text}\n")),
                    ContentBlock::ToolUse { name, input, .. } => {
                        out.push_str(&format!("{who} called {name} {input}\n"));
                    }
                    ContentBlock::ToolResult {
                        content, is_error, ..
                    } => {
                        let clipped: String = content.chars().take(SUMMARY_RESULT_CHARS).collect();
                        let mark = if *is_error { "error" } else { "result" };
                        out.push_str(&format!("Tool {mark}: {clipped}\n"));
                    }
                    ContentBlock::Image(image) => {
                        out.push_str(&format!("{who}: {}\n", image.label()));
                    }
                }
            }
        }
        out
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
            Approval::TurnGate { .. } => {}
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

    /// Rebuilt before every model call: byte-identical while the rules are unchanged.
    /// When the AGENTS.md chain changed, a one-line note goes into the user turn about to
    /// be sent (never into a sent turn).
    /// Emits the context receipt and warns when the rules exceed their budget.
    fn report_context(
        thread: &mut AgentThread,
        items: Vec<ContextItem>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        let rules: u64 = items.iter().filter(|i| i.rule).map(|i| i.tokens).sum();
        if rules > RULES_BUDGET_TOKENS {
            Self::emit(
                thread,
                on_event,
                AgentEvent::Notice {
                    text: format!(
                        "rules use about {rules} tokens, over the budget of {RULES_BUDGET_TOKENS}; they are re-sent every turn — shorten AGENTS.md / {META_FILE} rules"
                    ),
                },
            );
        }
        let total_tokens = items.iter().map(|i| i.tokens).sum();
        on_event(AgentEvent::Context {
            items,
            total_tokens,
        });
    }

    fn estimate_tokens(text: &str) -> u64 {
        (text.chars().count() as u64).div_ceil(4)
    }

    /// User prompts (user messages that start with text) with the configured prefix and
    /// suffix. Applied to every request in the same way, so the history and the prompt
    /// cache stay stable; the stored history keeps the plain text.
    fn wrap_user_prompts(
        messages: &[crate::llm::Message],
        wrap: &PromptWrap,
    ) -> Vec<crate::llm::Message> {
        if wrap.user_prefix.is_empty() && wrap.user_suffix.is_empty() {
            return messages.to_vec();
        }
        messages
            .iter()
            .map(|m| {
                let mut m = m.clone();
                // Attached images come first; the wrap goes on the first block after them.
                let first_text = m
                    .content
                    .iter_mut()
                    .find(|b| !matches!(b, ContentBlock::Image(_)))
                    .and_then(|b| match b {
                        ContentBlock::Text { text } => Some(text),
                        _ => None,
                    });
                if m.role == crate::llm::Role::User
                    && let Some(text) = first_text
                {
                    *text = wrap.wrap_user(text);
                }
                m
            })
            .collect()
    }

    fn system_prompt(
        &self,
        thread: &mut AgentThread,
        wrap: &PromptWrap,
    ) -> (String, Vec<ContextItem>) {
        Self::build_system(self.workspace_root, self.config, thread, wrap)
    }

    /// What sending `text` would put in front of the model now: the system prompt with
    /// its parts, and the user message with the prompt wrap. Calls no model and changes
    /// nothing. `user_prompt_submit` hooks are not run (they may have side effects).
    pub fn preview(
        workspace_root: &Path,
        config: &HarnessConfig,
        thread: &AgentThread,
        text: &str,
    ) -> PromptPreview {
        let wrap = PromptWrap::collect(workspace_root, &thread.scope);
        let mut probe = thread.clone();
        let (system, items) = Self::build_system(workspace_root, config, &mut probe, &wrap);
        let total_tokens = items.iter().map(|i| i.tokens).sum();
        let (hooks, _) = HookHelpers::collect(workspace_root, &thread.scope);
        PromptPreview {
            user_message: wrap.wrap_user(text),
            system,
            items,
            total_tokens,
            wraps: PromptWrap::sources(workspace_root, &thread.scope)
                .into_iter()
                .map(|(folder, prompt)| WrapSource { folder, prompt })
                .collect(),
            prompt_hooks: hooks
                .iter()
                .filter(|h| h.event == HookEvent::UserPromptSubmit)
                .map(|h| h.command.join(" "))
                .collect(),
        }
    }

    fn build_system(
        workspace_root: &Path,
        config: &HarnessConfig,
        thread: &mut AgentThread,
        wrap: &PromptWrap,
    ) -> (String, Vec<ContextItem>) {
        let chain = ScopeHelpers::collect_agents_chain(workspace_root, &thread.scope);
        let digest: String = chain
            .iter()
            .map(|(_, _, d)| d.as_str())
            .collect::<Vec<_>>()
            .join(",");
        if thread
            .rules_digest
            .as_ref()
            .is_some_and(|old| *old != digest)
        {
            thread.push_user_blocks(vec![ContentBlock::Text {
                text: "[Connor] Rules changed (AGENTS.md); the system prompt now has the current rules.".to_string(),
            }]);
        }
        thread.rules_digest = Some(digest);

        // (source, text, counts against the rules budget)
        let mut parts: Vec<(String, String, bool)> = Vec::new();
        if !wrap.system_prefix.is_empty() {
            parts.push((
                "system prefix".to_string(),
                wrap.system_prefix.clone(),
                true,
            ));
        }
        parts.push((
            "instructions".to_string(),
            format!(
                "You are Connor's coding agent, working in one scoped folder of this repository. Use the tools to read, edit, and verify. Keep changes small and finish with a short summary.\n\nACTIVE SCOPE: `{}`. You may read anywhere in the repo. Writes outside the scope and edits to `{META_FILE}` files pause for user approval. For a change in another component, prefer `request_change` over editing across the boundary. For a task with several steps, keep a todo list with the `todo` tool and update it as you go. Follow the verification steps in the AGENTS.md rules below.",
                thread.scope
            ),
            false,
        ));
        if thread.plan {
            parts.push(("plan mode".to_string(), PLAN_MODE_PROMPT.to_string(), false));
        }
        for rule in ConfigHelpers::rules() {
            if config.rules.contains(&rule.id) {
                parts.push((
                    format!("rule toggle: {}", rule.id),
                    format!("RULE: {}", rule.prompt),
                    true,
                ));
            }
        }
        for (path, content, _) in &chain {
            parts.push((path.clone(), format!("## {path}\n{}", content.trim()), true));
        }
        if let Some(statements) =
            crate::spec::StatementPrompt::collect(workspace_root, &thread.scope)
        {
            parts.push(("component statements".to_string(), statements, true));
        }
        if !thread.goal.trim().is_empty() {
            parts.push((
                "goal".to_string(),
                format!("GOAL: {}", thread.goal.trim()),
                false,
            ));
        }
        if let Some(summary) = thread.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push((
                "summary".to_string(),
                format!(
                    "EARLIER CONVERSATION (summary of compacted turns):\n{}",
                    summary.trim()
                ),
                false,
            ));
        }
        if !wrap.system_suffix.is_empty() {
            parts.push((
                "system suffix".to_string(),
                wrap.system_suffix.clone(),
                true,
            ));
        }
        let items = parts
            .iter()
            .map(|(source, text, rule)| ContextItem {
                source: source.clone(),
                tokens: Self::estimate_tokens(text),
                rule: *rule,
            })
            .collect();
        let prompt = parts
            .into_iter()
            .map(|(_, text, _)| text)
            .collect::<Vec<_>>()
            .join("\n\n");
        (prompt, items)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;
    use crate::llm::{Message, ModelResponse, Role, ScriptedClient, Usage};

    fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("runner-test").canonical();
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "Root rule.\n").unwrap();
        std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
        dir
    }

    fn reply(blocks: Vec<ContentBlock>, stop: StopReason) -> ModelResponse {
        ModelResponse {
            message: Message {
                role: Role::Assistant,
                content: blocks,
                raw: None,
            },
            stop,
            usage: Usage::default(),
            notices: Vec::new(),
        }
    }

    fn text(t: &str) -> ModelResponse {
        reply(
            vec![ContentBlock::Text {
                text: t.to_string(),
            }],
            StopReason::EndTurn,
        )
    }

    fn call(id: &str, name: &str, input: serde_json::Value) -> ModelResponse {
        reply(
            vec![ContentBlock::ToolUse {
                id: id.to_string(),
                name: name.to_string(),
                input,
            }],
            StopReason::ToolUse,
        )
    }

    fn runner<'a>(
        client: &'a ModelClient,
        root: &'a Path,
        config: &'a HarnessConfig,
    ) -> AgentRunner<'a> {
        AgentRunner {
            client,
            workspace_root: root,
            config,
            model: "m",
            limits: RunLimits {
                max_tokens: 1000,
                max_steps: 4,
                compact_at_tokens: 0,
            },
            saver: None,
        }
    }

    struct Fixture {
        root: PathBuf,
        /// Removes the temp repo when the fixture goes.
        _dir: crate::scope::TestRepo,
        client: ModelClient,
        config: HarnessConfig,
        thread: AgentThread,
        events: Vec<AgentEvent>,
    }

    impl Fixture {
        fn new(responses: Vec<ModelResponse>) -> Self {
            let dir = repo();
            Self {
                root: dir.to_path_buf(),
                _dir: dir,
                client: ModelClient::Scripted(ScriptedClient::new(responses)),
                config: HarnessConfig::default(),
                thread: AgentThread::new("t1".to_string(), "a".to_string(), "Fix a".to_string()),
                events: Vec::new(),
            }
        }

        async fn send(&mut self, text: &str) -> RunEnd {
            let runner = runner(&self.client, &self.root, &self.config);
            let events = &mut self.events;
            runner
                .send(&mut self.thread, text, &mut |e| events.push(e))
                .await
                .unwrap()
        }

        async fn resume(&mut self, decision: Decision) -> RunEnd {
            let runner = runner(&self.client, &self.root, &self.config);
            let events = &mut self.events;
            runner
                .resume(&mut self.thread, decision, &mut |e| events.push(e))
                .await
                .unwrap()
        }

        fn requests(&self) -> Vec<crate::llm::RecordedRequest> {
            match &self.client {
                ModelClient::Scripted(s) => s.requests(),
                _ => unreachable!(),
            }
        }
    }

    fn tool_results(message: &Message) -> Vec<(String, bool)> {
        message
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolResult {
                    content, is_error, ..
                } => Some((content.clone(), *is_error)),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn attached_images_reach_the_model_and_compact_as_labels() {
        use crate::agent::attachments::{AttachmentStore, NewImage, tests};
        let mut f = Fixture::new(vec![text("a png"), text("still a png")]);
        let bytes = tests::png();
        let store = AttachmentStore::new(&f.root);
        let image = NewImage {
            name: Some("shot.png"),
            bytes: &bytes,
        };
        store
            .attach(&mut f.thread, std::slice::from_ref(&image))
            .unwrap();
        // As after a reload: the bytes are not in the thread log.
        if let ContentBlock::Image(i) = &mut f.thread.messages[0].content[0] {
            i.data = None;
        }
        f.send("what is this?").await;
        let requests = f.requests();
        match &requests[0].messages[0].content[..] {
            [ContentBlock::Image(i), ContentBlock::Text { text }] => {
                assert!(i.data.is_some());
                assert_eq!(text, "what is this?");
            }
            other => panic!("unexpected blocks: {other:?}"),
        }
        let transcript = AgentRunner::transcript(None, &f.thread.messages);
        assert!(
            transcript.starts_with("User: [image: shot.png, 2x3]\nUser: what is this?\n"),
            "{transcript}"
        );
        // Images only: no empty text block.
        store
            .attach(&mut f.thread, std::slice::from_ref(&image))
            .unwrap();
        f.send("  ").await;
        let requests = f.requests();
        let last = &requests[1].messages[2];
        assert_eq!(last.content.len(), 1);
        assert!(matches!(last.content[0], ContentBlock::Image(_)));
    }

    #[tokio::test]
    async fn tools_run_and_prompt_is_rebuilt_identically() {
        let mut f = Fixture::new(vec![
            call("c1", "read_file", json!({ "path": "a/f.txt" })),
            text("done"),
        ]);
        assert_eq!(f.send("read it").await, RunEnd::Done(StopReason::EndTurn));
        let requests = f.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].system, requests[1].system);
        assert!(requests[0].system.contains("Root rule."));
        assert!(requests[0].system.contains("ACTIVE SCOPE: `a`"));
        assert!(requests[0].system.contains("GOAL: Fix a"));
        assert!(!requests[0].system.contains("structured JSON"));
        assert_eq!(requests[0].tool_names.len(), 9);
        assert_eq!(f.thread.messages.len(), 4);
        assert_eq!(
            tool_results(&f.thread.messages[2]),
            [("     1\thello\n".to_string(), false)]
        );
        // The second request saw the first one's history unchanged (append-only).
        assert_eq!(requests[1].messages[..1], requests[0].messages[..]);
    }

    #[tokio::test]
    async fn a_run_follows_the_table_across_a_pause_and_replays_from_its_log() {
        use crate::agent::{RunEvent, RunMachine, RunPhase};
        let mut f = Fixture::new(vec![
            call(
                "c1",
                "write_file",
                json!({ "path": "b/new.txt", "content": "x" }),
            ),
            text("written"),
        ]);
        f.send("write b").await;
        assert_eq!(f.thread.run.phase(), RunPhase::Paused);
        f.resume(Decision::AllowOnce).await;
        assert_eq!(f.thread.run.phase(), RunPhase::Ended);
        let events: Vec<RunEvent> = f.thread.run.unsaved().iter().map(|t| t.event).collect();
        assert_eq!(
            events,
            [
                RunEvent::Send,
                RunEvent::ToolUse,
                RunEvent::NeedsApproval,
                RunEvent::Decision,
                RunEvent::Results,
                RunEvent::EndTurn,
            ]
        );
        assert_eq!(RunMachine::replay(f.thread.run.unsaved()), Ok(6));
        // The stream gets one `phase` event per transition, with the transition.
        let phases: Vec<(RunPhase, Option<RunEvent>)> = f
            .events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Phase(view) => Some((view.phase, view.last.map(|t| t.event))),
                _ => None,
            })
            .collect();
        assert_eq!(phases.len(), 6);
        assert_eq!(phases[2], (RunPhase::Paused, Some(RunEvent::NeedsApproval)));
        assert_eq!(phases[5], (RunPhase::Ended, Some(RunEvent::EndTurn)));
    }

    #[tokio::test]
    async fn a_decision_without_a_pending_call_is_refused_by_the_table() {
        let mut f = Fixture::new(vec![text("hi")]);
        let err = runner(&f.client, &f.root, &f.config)
            .resume(&mut f.thread, Decision::AllowOnce, &mut |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, AgentError::NothingPending), "{err:?}");
        assert!(f.thread.run.unsaved().is_empty());
    }

    #[tokio::test]
    async fn a_cancelled_run_ends_cancelled_not_blocked() {
        let mut f = Fixture::new(vec![text("never reached")]);
        let cancel = RunCancel::new();
        cancel.cancel();
        f.thread.cancel = Some(cancel);
        assert_eq!(f.send("go").await, RunEnd::Cancelled);
        assert_eq!(f.thread.run.phase(), crate::agent::RunPhase::Ended);
    }

    /// Cancels `cancel` after a short wait, while the run is busy.
    fn cancel_soon(cancel: &RunCancel) {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            cancel.cancel();
        });
    }

    /// True when the pid in `file` is gone within a few seconds.
    async fn process_ends(file: &Path) -> bool {
        for _ in 0..100 {
            if let Ok(pid) = std::fs::read_to_string(file) {
                let alive = std::process::Command::new("kill")
                    .args(["-0", pid.trim()])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !alive {
                    return true;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_cancel_stops_a_slow_model_call_and_keeps_the_message() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        // Accepts the request and never answers.
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming().flatten() {
                held.push(stream);
            }
        });
        let client = ModelClient::Anthropic(
            crate::llm::AnthropicClient::from_vars("low", &|name| match name {
                "ANTHROPIC_API_KEY" => Some("k".to_string()),
                "ANTHROPIC_BASE_URL" => Some(base.clone()),
                _ => None,
            })
            .unwrap(),
        );
        let mut f = Fixture::new(Vec::new());
        let cancel = RunCancel::new();
        f.thread.cancel = Some(cancel.clone());
        cancel_soon(&cancel);
        let started = std::time::Instant::now();
        let end = AgentRunner {
            client: &client,
            ..runner(&f.client, &f.root, &f.config)
        }
        .send(&mut f.thread, "go", &mut |_| {})
        .await
        .unwrap();
        assert_eq!(end, RunEnd::Cancelled);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(f.thread.run.phase(), crate::agent::RunPhase::Ended);
        // The prompt stays as the unsent tail; the next message joins it.
        assert_eq!(f.thread.messages.len(), 1);
        assert_eq!(f.thread.messages[0].role, Role::User);
    }

    #[tokio::test]
    async fn a_cancel_stops_a_running_tool_and_answers_every_call() {
        let script = "sleep 60 & echo $! > pid; wait";
        let mut f = Fixture::new(vec![reply(
            vec![
                ContentBlock::ToolUse {
                    id: "c1".to_string(),
                    name: "run_command".to_string(),
                    input: json!({ "argv": ["sh", "-c", script] }),
                },
                ContentBlock::ToolUse {
                    id: "c2".to_string(),
                    name: "read_file".to_string(),
                    input: json!({ "path": "a/f.txt" }),
                },
            ],
            StopReason::ToolUse,
        )]);
        f.thread.allowed_commands.insert(vec![
            "sh".to_string(),
            "-c".to_string(),
            script.to_string(),
        ]);
        let cancel = RunCancel::new();
        f.thread.cancel = Some(cancel.clone());
        cancel_soon(&cancel);
        let started = std::time::Instant::now();
        assert_eq!(f.send("go").await, RunEnd::Cancelled);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert!(process_ends(&f.root.join("pid")).await);
        // The history is valid for the next request: both calls have a result.
        let results: Vec<(String, bool)> = f.thread.messages[2]
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolResult {
                    tool_use_id,
                    is_error,
                    ..
                } => Some((tool_use_id.clone(), *is_error)),
                _ => None,
            })
            .collect();
        assert_eq!(
            results,
            [("c1".to_string(), true), ("c2".to_string(), true)]
        );
    }

    #[tokio::test]
    async fn a_cancelled_command_ends_cancelled() {
        let argv: Vec<String> = ["sh", "-c", "sleep 60 & echo $! > pid; wait"]
            .map(str::to_string)
            .to_vec();
        let mut f = Fixture::new(Vec::new());
        f.thread.allowed_commands.insert(argv.clone());
        let cancel = RunCancel::new();
        f.thread.cancel = Some(cancel.clone());
        cancel_soon(&cancel);
        let end = runner(&f.client, &f.root, &f.config)
            .command(&mut f.thread, argv, &mut |_| {})
            .await
            .unwrap();
        assert_eq!(end, RunEnd::Cancelled);
        assert!(process_ends(&f.root.join("pid")).await);
        let log = f.thread.run.unsaved();
        assert_eq!(log[log.len() - 1].event, crate::agent::RunEvent::Cancel);
    }

    /// The thread of a fixture under a new store, saved mid-step: its last message is a tool
    /// call and no result was saved.
    fn interrupted_thread(f: &mut Fixture) -> crate::agent::ThreadStore {
        let store = crate::agent::ThreadStore::new(&f.root);
        let header = crate::agent::ThreadHeader {
            id: f.thread.id.clone(),
            goal: String::new(),
            title: None,
            provider: "anthropic".to_string(),
            model: "m".to_string(),
            effort: None,
            created_ms: 1,
            origin: crate::agent::ThreadOrigin::Root,
            worktree: None,
            archived: false,
        };
        store.create(&header, &f.thread).unwrap();
        f.thread.run.start(false);
        f.thread.run.apply(RunEvent::Send).unwrap();
        f.thread.push_user_blocks(vec![ContentBlock::Text {
            text: "go".to_string(),
        }]);
        f.thread.messages.push(Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "c1".to_string(),
                name: "read_file".to_string(),
                input: json!({ "path": "a/f.txt" }),
            }],
            raw: None,
        });
        f.thread.run.apply(RunEvent::ToolUse).unwrap();
        store.save(&mut f.thread, 0).unwrap();
        store
    }

    #[tokio::test]
    async fn decide_logs_the_answer_and_resumes() {
        use crate::agent::DecideInput;
        let mut f = Fixture::new(vec![
            call(
                "c1",
                "write_file",
                json!({ "path": "b/new.txt", "content": "x" }),
            ),
            text("written"),
        ]);
        assert!(matches!(f.send("write b").await, RunEnd::Paused(_)));
        let header = saved_header("t1", None, None);
        let events = &mut f.events;
        let end = runner(&f.client, &f.root, &f.config)
            .decide(
                DecideInput {
                    header: &header,
                    thread: &mut f.thread,
                    decision: Decision::Deny,
                },
                &mut |e| events.push(e),
            )
            .await
            .unwrap();
        assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
        let log = std::fs::read_to_string(f.root.join(crate::feedback::FEEDBACK_LOG)).unwrap();
        assert!(log.contains("\"deny\""), "{log}");
    }

    #[tokio::test]
    async fn a_run_that_stopped_mid_step_resumes_with_every_call_answered() {
        let mut f = Fixture::new(vec![text("resumed")]);
        let store = interrupted_thread(&mut f);
        let (_, loaded, saved) = store.load(&f.thread.id).unwrap();
        assert_eq!(loaded.run.phase(), RunPhase::RunningTools);
        f.thread = loaded;
        assert_eq!(f.send("carry on").await, RunEnd::Done(StopReason::EndTurn));
        let ModelClient::Scripted(scripted) = &f.client else {
            panic!("scripted client");
        };
        let request = scripted.requests().remove(0);
        // The request history has a result for the interrupted call, then the new text.
        let last = request.messages.last().unwrap();
        assert!(matches!(
            &last.content[0],
            ContentBlock::ToolResult { tool_use_id, is_error: true, content, .. }
                if tool_use_id == "c1" && content.starts_with("interrupted")
        ));
        assert!(matches!(&last.content[1], ContentBlock::Text { text } if text == "carry on"));
        store.save(&mut f.thread, saved).unwrap();
        let log = store.transitions(&f.thread.id).unwrap();
        assert_eq!(
            log.iter()
                .map(|t| t.event)
                .filter(|e| *e == RunEvent::Interrupted)
                .count(),
            1
        );
        assert_eq!(crate::agent::RunMachine::replay(&log), Ok(log.len()));
    }

    #[tokio::test]
    async fn a_paused_thread_keeps_its_call_open() {
        let mut f = Fixture::new(vec![call(
            "c1",
            "write_file",
            json!({ "path": "b/new.txt", "content": "x" }),
        )]);
        assert!(matches!(f.send("write b").await, RunEnd::Paused(_)));
        let mut copy = f.thread.clone();
        copy.close_interrupted();
        assert_eq!(copy.messages, f.thread.messages, "pending: no repair");
    }

    #[tokio::test]
    async fn a_failed_step_is_saved_by_the_step_before_it() {
        // The second model call fails; the caller saves nothing.
        let mut f = Fixture::new(vec![call("c1", "read_file", json!({ "path": "a/f.txt" }))]);
        let store = crate::agent::ThreadStore::new(&f.root);
        let header = crate::agent::ThreadHeader {
            id: f.thread.id.clone(),
            goal: String::new(),
            title: None,
            provider: "anthropic".to_string(),
            model: "m".to_string(),
            effort: None,
            created_ms: 1,
            origin: crate::agent::ThreadOrigin::Root,
            worktree: None,
            archived: false,
        };
        store.create(&header, &f.thread).unwrap();
        let saver = crate::agent::ThreadSaver::new(crate::agent::ThreadStore::new(&f.root), 0);
        let events = &mut f.events;
        let run = AgentRunner {
            saver: Some(&saver),
            ..runner(&f.client, &f.root, &f.config)
        }
        .send(&mut f.thread, "go", &mut |e| events.push(e))
        .await;
        assert!(run.is_err());
        let (_, loaded, _) = store.load(&f.thread.id).unwrap();
        assert_eq!(loaded.messages.len(), 3, "{:?}", loaded.messages);
        assert!(matches!(
            &loaded.messages[2].content[0],
            ContentBlock::ToolResult { .. }
        ));
    }

    #[tokio::test]
    async fn out_of_scope_write_pauses_then_allow_once_runs_it() {
        let mut f = Fixture::new(vec![
            call(
                "c1",
                "write_file",
                json!({ "path": "b/new.txt", "content": "x" }),
            ),
            text("written"),
        ]);
        let end = f.send("write b").await;
        assert!(matches!(end, RunEnd::Paused(Approval::Write { .. })));
        assert!(!f.root.join("b/new.txt").exists());
        assert!(f.thread.pending.is_some());
        let err = runner(&f.client, &f.root, &f.config)
            .send(&mut f.thread.clone(), "again", &mut |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, AgentError::AwaitingApproval));

        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("b/new.txt")).unwrap(),
            "x"
        );
        assert_eq!(f.thread.scope, "a");
        assert!(f.thread.pending.is_none());
    }

    #[tokio::test]
    async fn allow_always_widens_scope_to_common_ancestor() {
        let mut f = Fixture::new(vec![
            call(
                "c1",
                "write_file",
                json!({ "path": "b/new.txt", "content": "x" }),
            ),
            text("ok"),
        ]);
        f.send("write b").await;
        f.resume(Decision::AllowAlways).await;
        assert_eq!(f.thread.scope, ".");
        assert!(f.events.contains(&AgentEvent::ScopeChanged {
            scope: ".".to_string()
        }));
    }

    #[tokio::test]
    async fn deny_returns_an_error_result_and_continues() {
        let mut f = Fixture::new(vec![
            call("c1", "run_command", json!({ "argv": ["touch", "a/x"] })),
            text("understood"),
        ]);
        f.send("touch").await;
        assert_eq!(
            f.resume(Decision::Deny).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert!(!f.root.join("a/x").exists());
        assert_eq!(
            tool_results(&f.thread.messages[2]),
            [("denied by the user".to_string(), true)]
        );
    }

    #[tokio::test]
    async fn allow_always_command_is_remembered() {
        let argv = json!({ "argv": ["touch", "a/x"] });
        let mut f = Fixture::new(vec![
            call("c1", "run_command", argv.clone()),
            call("c2", "run_command", argv),
            text("ok"),
        ]);
        f.send("touch twice").await;
        assert_eq!(
            f.resume(Decision::AllowAlways).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert!(f.root.join("a/x").exists());
    }

    #[tokio::test]
    async fn step_limit_stops_the_run() {
        let responses = (0..5)
            .map(|i| call(&format!("c{i}"), "list_dir", json!({ "path": "a" })))
            .collect();
        let mut f = Fixture::new(responses);
        assert_eq!(f.send("loop").await, RunEnd::StepLimit);
        assert_eq!(f.requests().len(), 4);
    }

    #[tokio::test]
    async fn max_tokens_with_tool_use_closes_the_calls() {
        let mut truncated = call("c1", "list_dir", json!({ "path": "a" }));
        truncated.stop = StopReason::MaxTokens;
        let mut f = Fixture::new(vec![truncated, text("ok")]);
        assert_eq!(f.send("go").await, RunEnd::Done(StopReason::MaxTokens));
        let results = tool_results(f.thread.messages.last().unwrap());
        assert_eq!(results.len(), 1);
        assert!(results[0].1);
        // The next user message joins that unsent turn instead of starting a new one.
        f.send("continue").await;
        assert_eq!(f.thread.messages[2].content.len(), 2);
    }

    #[tokio::test]
    async fn rule_change_adds_a_note_to_the_next_user_turn() {
        let mut f = Fixture::new(vec![text("one"), text("two")]);
        f.send("first").await;
        std::fs::write(f.root.join("AGENTS.md"), "Changed rule.\n").unwrap();
        f.send("second").await;
        let requests = f.requests();
        assert!(requests[1].system.contains("Changed rule."));
        let last_user = requests[1].messages.last().unwrap();
        assert!(
            matches!(&last_user.content[1], ContentBlock::Text { text } if text.contains("Rules changed"))
        );
    }

    /// Writes `script` as a hook and lists it in the root `.connor.jsonc`.
    fn add_hook(root: &Path, event: &str, tools: &[&str], script: &str) {
        let name = format!("hook-{event}.sh");
        std::fs::write(root.join(&name), script).unwrap();
        let path = root.join(crate::scope::META_FILE);
        let mut meta: serde_json::Value = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| json!({ "title": "R", "oneLiner": "r", "hooks": [] }));
        meta["hooks"].as_array_mut().unwrap().push(json!({
            "event": event,
            "command": ["sh", root.join(&name).display().to_string()],
            "tools": tools,
        }));
        std::fs::write(path, meta.to_string()).unwrap();
    }

    fn hook_outcomes(events: &[AgentEvent]) -> Vec<(String, String)> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Hook { event, outcome, .. } => {
                    Some((event.as_str().to_string(), outcome.clone()))
                }
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn pre_tool_hook_blocks_with_a_reason_the_model_sees() {
        let mut f = Fixture::new(vec![
            call(
                "c1",
                "write_file",
                json!({ "path": "a/new.txt", "content": "x" }),
            ),
            text("ok"),
        ]);
        add_hook(
            &f.root,
            "pre_tool",
            &["write_file"],
            "echo 'no writes here' >&2; exit 2",
        );
        assert_eq!(f.send("write").await, RunEnd::Done(StopReason::EndTurn));
        assert!(!f.root.join("a/new.txt").exists());
        assert_eq!(
            tool_results(&f.thread.messages[2]),
            [("blocked by hook: no writes here".to_string(), true)]
        );
        assert_eq!(
            hook_outcomes(&f.events),
            [("pre_tool".to_string(), "block".to_string())]
        );
    }

    #[tokio::test]
    async fn post_tool_hook_context_is_appended_to_the_result() {
        let mut f = Fixture::new(vec![
            call("c1", "read_file", json!({ "path": "a/f.txt" })),
            text("ok"),
        ]);
        add_hook(&f.root, "post_tool", &[], "echo 'remember the tests'");
        f.send("read").await;
        let results = tool_results(&f.thread.messages[2]);
        assert!(
            results[0].0.ends_with("\n[hook] remember the tests"),
            "{results:?}"
        );
    }

    #[tokio::test]
    async fn turn_end_hook_sends_the_agent_back_once() {
        let mut f = Fixture::new(vec![text("done"), text("checked")]);
        add_hook(
            &f.root,
            "turn_end",
            &[],
            "if [ -f marker ]; then exit 0; fi; touch marker; echo 'run connor check first' >&2; exit 2",
        );
        assert_eq!(f.send("finish").await, RunEnd::Done(StopReason::EndTurn));
        let requests = f.requests();
        assert_eq!(requests.len(), 2);
        let last_user = requests[1].messages.last().unwrap();
        assert!(
            matches!(&last_user.content[0], ContentBlock::Text { text } if text == "[hook] run connor check first")
        );
        assert_eq!(
            hook_outcomes(&f.events),
            [("turn_end".to_string(), "block".to_string())]
        );
    }

    const VALID_META: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }\n";

    /// A root and an `a` component; `a/sub/Cargo.toml` then is a C0001 finding in `a`.
    fn gated_repo(f: &Fixture) {
        std::fs::write(f.root.join(".connor.jsonc"), VALID_META).unwrap();
        std::fs::write(f.root.join("a/.connor.jsonc"), VALID_META).unwrap();
    }

    fn write_manifest() -> ModelResponse {
        call(
            "w1",
            "write_file",
            json!({ "path": "a/sub/Cargo.toml", "content": "[package]\nname = \"x\"\n" }),
        )
    }

    #[tokio::test]
    async fn turn_gate_sends_the_model_back_then_lets_the_user_override() {
        let mut f = Fixture::new(vec![write_manifest(), text("done"), text("still done")]);
        gated_repo(&f);
        let end = f.send("add a package").await;
        let RunEnd::Paused(Approval::TurnGate { reason }) = end else {
            panic!("the gate should hold the turn: {end:?}");
        };
        assert!(reason.contains("C0001"), "{reason}");
        let requests = f.requests();
        assert_eq!(requests.len(), 3, "the model went back once");
        let note = requests[2].messages.last().unwrap();
        assert!(
            matches!(&note.content[0], ContentBlock::Text { text } if text.starts_with("[gate]") && text.contains("C0001"))
        );
        assert!(f.thread.pending.is_some());
        assert_eq!(f.thread.run.phase(), RunPhase::Paused);
        let end = f.resume(Decision::AllowOnce).await;
        assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
        assert_eq!(f.thread.run.phase(), RunPhase::Ended);
        assert!(f.thread.pending.is_none());
    }

    #[tokio::test]
    async fn denying_the_gate_sends_the_model_back_and_asks_again() {
        let mut f = Fixture::new(vec![
            write_manifest(),
            text("done"),
            text("still done"),
            text("and again"),
        ]);
        gated_repo(&f);
        assert!(matches!(
            f.send("add a package").await,
            RunEnd::Paused(Approval::TurnGate { .. })
        ));
        assert!(matches!(
            f.resume(Decision::Deny).await,
            RunEnd::Paused(Approval::TurnGate { .. })
        ));
        assert_eq!(f.requests().len(), 4);
    }

    #[tokio::test]
    async fn a_finding_from_before_the_turn_is_not_new() {
        let mut f = Fixture::new(vec![
            call(
                "w1",
                "write_file",
                json!({ "path": "a/note.txt", "content": "x" }),
            ),
            text("done"),
        ]);
        gated_repo(&f);
        std::fs::create_dir_all(f.root.join("a/sub")).unwrap();
        std::fs::write(f.root.join("a/sub/Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        assert_eq!(
            f.send("write a note").await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert_eq!(f.requests().len(), 2, "no gate note");
    }

    #[tokio::test]
    async fn component_checks_warn_the_next_turn_without_blocking() {
        let mut f = Fixture::new(vec![
            call(
                "c1",
                "write_file",
                json!({ "path": "a/x.rs", "content": "bad" }),
            ),
            text("done"),
            call(
                "c2",
                "write_file",
                json!({ "path": "a/x.rs", "content": "good" }),
            ),
            text("fixed"),
        ]);
        std::fs::write(
            f.root.join("a/.connor.jsonc"),
            json!({ "title": "A", "oneLiner": "a", "checks": [ { "command":
                ["sh", "-c", "grep -q good a/x.rs || { echo 'x.rs is bad'; exit 1; }"] } ] })
            .to_string(),
        )
        .unwrap();
        let checks = |events: &[AgentEvent]| -> Vec<bool> {
            events
                .iter()
                .filter_map(|e| match e {
                    AgentEvent::Check { run } => Some(run.ok),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(f.send("write").await, RunEnd::Done(StopReason::EndTurn));
        assert_eq!(checks(&f.events), [false]);
        assert_eq!(
            f.requests().len(),
            2,
            "a failed check does not send the agent back"
        );
        f.events.clear();
        assert_eq!(f.send("fix it").await, RunEnd::Done(StopReason::EndTurn));
        let sent = &f.requests()[2].messages;
        let user = &sent[sent.len() - 1].content;
        assert!(
            matches!(&user[0], ContentBlock::Text { text }
                if text.starts_with("[check]") && text.contains("x.rs is bad") && text.contains("in `a`")),
            "{user:?}"
        );
        assert!(matches!(&user[1], ContentBlock::Text { text } if text == "fix it"));
        assert_eq!(checks(&f.events), [true]);
        assert!(matches!(
            f.thread.messages.last().unwrap().role,
            Role::Assistant
        ));
    }

    #[test]
    fn preview_shows_the_wrapped_message_without_changing_the_thread() {
        let f = Fixture::new(vec![]);
        std::fs::write(
            f.root.join(META_FILE),
            json!({ "title": "R", "oneLiner": "r", "prompt": { "userPrefix": "Be brief.", "systemSuffix": "Run checks." } }).to_string(),
        )
        .unwrap();
        std::fs::write(
            f.root.join("a").join(META_FILE),
            json!({ "title": "A", "oneLiner": "a", "prompt": { "userSuffix": "Stay in a." },
                "hooks": [ { "event": "user_prompt_submit", "command": ["guard.sh"] } ] })
            .to_string(),
        )
        .unwrap();
        let before = f.thread.clone();
        let p = AgentRunner::preview(&f.root, &f.config, &f.thread, "fix it");
        assert_eq!(p.user_message, "Be brief.\n\nfix it\n\nStay in a.");
        assert_eq!(
            p.wraps
                .iter()
                .map(|w| w.folder.as_str())
                .collect::<Vec<_>>(),
            [".", "a"]
        );
        assert!(p.system.ends_with("Run checks."), "{}", p.system);
        assert!(p.items.iter().any(|i| i.source == "goal"));
        assert_eq!(
            p.total_tokens,
            p.items.iter().map(|i| i.tokens).sum::<u64>()
        );
        assert_eq!(p.prompt_hooks, ["guard.sh"]);
        assert_eq!(
            serde_json::to_value(&f.thread).unwrap(),
            serde_json::to_value(&before).unwrap(),
            "preview changes nothing"
        );
    }

    #[tokio::test]
    async fn prompt_hook_blocks_or_adds_context() {
        let mut f = Fixture::new(vec![text("ok")]);
        add_hook(
            &f.root,
            "user_prompt_submit",
            &[],
            r#"case "$(cat)" in *secret*) echo 'no secrets' >&2; exit 2;; *) echo 'scope is a';; esac"#,
        );
        assert_eq!(
            f.send("my secret").await,
            RunEnd::Blocked("no secrets".to_string())
        );
        assert!(f.thread.messages.is_empty());
        assert!(f.requests().is_empty());
        f.send("hello").await;
        let sent = &f.requests()[0].messages[0];
        assert!(
            matches!(&sent.content[1], ContentBlock::Text { text } if text == "[hook] scope is a")
        );
    }

    #[tokio::test]
    async fn failing_hook_is_reported_and_does_not_block() {
        let mut f = Fixture::new(vec![
            call("c1", "list_dir", json!({ "path": "a" })),
            text("ok"),
        ]);
        add_hook(&f.root, "pre_tool", &[], "exit 7");
        assert_eq!(f.send("list").await, RunEnd::Done(StopReason::EndTurn));
        assert!(!tool_results(&f.thread.messages[2])[0].1);
        assert_eq!(
            hook_outcomes(&f.events),
            [("pre_tool".to_string(), "failed".to_string())]
        );
    }

    #[tokio::test]
    async fn approved_command_blocked_by_sandbox_asks_again_then_runs_unsandboxed() {
        if crate::agent::Sandbox::detect() == crate::agent::Sandbox::None {
            crate::scope::test_skip::skipped("no OS sandbox");
            return;
        }
        let mut f = Fixture::new(vec![
            call("c1", "run_command", json!({ "argv": ["touch", "b/x"] })),
            text("done"),
        ]);
        f.root = crate::agent::tools::tests::repo_outside_temp("runner");
        assert!(matches!(
            f.send("touch b").await,
            RunEnd::Paused(Approval::Command { .. })
        ));
        assert!(matches!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Paused(Approval::Unsandboxed { .. })
        ));
        assert!(!f.root.join("b/x").exists());
        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert!(f.root.join("b/x").exists());
    }

    #[tokio::test]
    async fn compaction_replaces_old_turns_with_a_summary_in_the_system_prompt() {
        let mut f = Fixture::new(vec![
            call("c1", "read_file", json!({ "path": "a/f.txt" })),
            text("read it"),
            text("SUMMARY: read a/f.txt"),
            text("second answer"),
        ]);
        f.send("first task").await;
        assert_eq!(f.thread.messages.len(), 4);
        f.thread.context_tokens = 1_000;
        let runner = AgentRunner {
            client: &f.client,
            workspace_root: &f.root,
            config: &f.config,
            model: "m",
            limits: RunLimits {
                max_tokens: 1000,
                max_steps: 4,
                compact_at_tokens: 500,
            },
            saver: None,
        };
        let events = &mut f.events;
        runner
            .send(&mut f.thread, "second task", &mut |e| events.push(e))
            .await
            .unwrap();
        // The summary call saw the old turns; the old turns are gone from history.
        let requests = f.requests();
        let summary_request = &requests[2];
        assert!(summary_request.tool_names.is_empty());
        assert!(format!("{:?}", summary_request.messages).contains("read_file"));
        assert_eq!(f.thread.summary.as_deref(), Some("SUMMARY: read a/f.txt"));
        assert!(
            matches!(&f.thread.messages[0].content[0], ContentBlock::Text { text } if text == "second task")
        );
        assert!(
            requests[3].system.contains(
                "EARLIER CONVERSATION (summary of compacted turns):\nSUMMARY: read a/f.txt"
            )
        );
        assert!(f.events.iter().any(|e| matches!(
            e,
            AgentEvent::Compacted {
                removed_messages: 4,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn nothing_to_compact_with_a_single_prompt() {
        let mut f = Fixture::new(vec![text("one")]);
        f.send("only").await;
        let runner = runner(&f.client, &f.root, &f.config);
        let compacted = runner
            .compact(&mut f.thread, None, &mut |_| {})
            .await
            .unwrap();
        assert!(!compacted);
        assert_eq!(f.thread.messages.len(), 2);
    }

    #[tokio::test]
    async fn compact_now_passes_the_focus_and_reports_tokens() {
        let mut f = Fixture::new(vec![
            text("first answer with many words in it"),
            text("second answer"),
            text("S"),
        ]);
        f.send("first task, a long prompt about the API").await;
        f.send("second task").await;
        let runner = runner(&f.client, &f.root, &f.config);
        let events = &mut f.events;
        let compacted = runner
            .compact(&mut f.thread, Some("keep the API decisions"), &mut |e| {
                events.push(e);
            })
            .await
            .unwrap();
        assert!(compacted);
        let requests = f.requests();
        let prompt = format!("{:?}", requests[2].messages);
        assert!(
            prompt.contains("FOCUS (from the user): keep the API decisions"),
            "{prompt}"
        );
        assert_eq!(f.thread.summary.as_deref(), Some("S"));
        let (before, after) = f
            .events
            .iter()
            .find_map(|e| match e {
                AgentEvent::Compacted {
                    tokens_before,
                    tokens_after,
                    ..
                } => Some((*tokens_before, *tokens_after)),
                _ => None,
            })
            .unwrap();
        assert!(after < before, "{before} -> {after}");
        // Without a focus the prompt has no focus line.
        assert!(!AgentRunner::summary_prompt(None).contains("FOCUS"));
        assert!(!AgentRunner::summary_prompt(Some("  ")).contains("FOCUS"));
    }

    /// A long single turn: `steps` reads of a 200-line file; the last read reports
    /// `last_input` tokens. Then `tail` responses.
    fn long_turn(steps: usize, last_input: u64, tail: Vec<ModelResponse>) -> Fixture {
        let mut responses: Vec<ModelResponse> = (0..steps)
            .map(|i| {
                call(
                    &format!("c{i}"),
                    "read_file",
                    json!({ "path": "a/big.txt" }),
                )
            })
            .collect();
        if let Some(last) = responses.last_mut() {
            last.usage.input_tokens = last_input;
        }
        responses.extend(tail);
        let f = Fixture::new(responses);
        let big = (0..200)
            .map(|i| format!("line {i} of the output"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(f.root.join("a/big.txt"), big).unwrap();
        f
    }

    async fn send_with_threshold(f: &mut Fixture, text: &str, compact_at_tokens: u64) {
        let runner = AgentRunner {
            limits: RunLimits {
                max_tokens: 1000,
                max_steps: 10,
                compact_at_tokens,
            },
            ..runner(&f.client, &f.root, &f.config)
        };
        let events = &mut f.events;
        runner
            .send(&mut f.thread, text, &mut |e| events.push(e))
            .await
            .unwrap();
    }

    /// Starts with a user text, roles alternate, and every tool result answers a call of
    /// the message before it (valid for Anthropic and OpenAI).
    fn assert_valid_history(messages: &[Message]) {
        assert_eq!(messages[0].role, Role::User);
        assert!(matches!(messages[0].content[0], ContentBlock::Text { .. }));
        for pair in messages.windows(2) {
            assert_ne!(pair[0].role, pair[1].role);
        }
        for (i, message) in messages.iter().enumerate() {
            for block in &message.content {
                if let ContentBlock::ToolResult { tool_use_id, .. } = block {
                    assert!(messages[i - 1].content.iter().any(
                        |b| matches!(b, ContentBlock::ToolUse { id, .. } if id == tool_use_id)
                    ));
                }
            }
        }
    }

    fn pruned_event(events: &[AgentEvent]) -> Option<usize> {
        events.iter().find_map(|e| match e {
            AgentEvent::Pruned { results, .. } => Some(*results),
            _ => None,
        })
    }

    #[tokio::test]
    async fn long_turn_over_the_threshold_prunes_old_results_without_a_model_call() {
        let mut f = long_turn(6, 3_500, vec![text("done")]);
        send_with_threshold(&mut f, "do the task", 3_000).await;
        // 6 steps, the last 4 stay: 2 results pruned, which is enough; no summary call.
        assert_eq!(pruned_event(&f.events), Some(2));
        assert!(
            !f.events
                .iter()
                .any(|e| matches!(e, AgentEvent::Compacted { .. }))
        );
        let requests = f.requests();
        assert_eq!(requests.len(), 7);
        let last = &requests[6].messages;
        assert!(tool_results(&last[2])[0].0.contains("pruned by Connor"));
        assert!(tool_results(&last[4])[0].0.contains("pruned by Connor"));
        assert!(!tool_results(&last[6])[0].0.contains("pruned by Connor"));
        assert_valid_history(last);
        assert_eq!(
            f.thread
                .rewritten_messages
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            vec![2, 4]
        );
    }

    #[tokio::test]
    async fn long_turn_still_over_after_pruning_is_compacted_inside_the_turn() {
        let mut f = long_turn(6, 9_000, vec![text("SUMMARY mid"), text("done")]);
        let store = ThreadStore::new(&f.root);
        store
            .create(&saved_header("t1", None, None), &f.thread)
            .unwrap();
        send_with_threshold(&mut f, "do the task", 3_000).await;
        assert_eq!(pruned_event(&f.events), Some(2));
        assert!(f.events.iter().any(|e| matches!(
            e,
            AgentEvent::Compacted {
                removed_messages: 4,
                ..
            }
        )));
        let requests = f.requests();
        let summary = format!("{:?}", requests[6].messages);
        assert!(summary.contains("middle of the current turn"), "{summary}");
        assert!(
            summary.contains("<prompt>\\ndo the task\\n</prompt>"),
            "{summary}"
        );
        assert!(summary.contains("Assistant called read_file"));
        // The model continues from the note (with the prompt), then the last 4 steps.
        let last = &requests[7].messages;
        assert_valid_history(last);
        assert_eq!(last.len(), 1 + 4 * 2);
        assert!(matches!(
            &last[0].content[0],
            ContentBlock::Text { text } if text.starts_with(super::super::prune::MID_TURN_NOTE)
                && text.ends_with("do the task")
        ));
        assert!(requests[7].system.contains("SUMMARY mid"));
        assert_eq!(f.thread.compacted_messages, 4);
        // Saved after the run (the cut messages were never saved), then loaded.
        let saved = store.save(&mut f.thread, 0).unwrap();
        let (_, loaded, loaded_saved) = store.load("t1").unwrap();
        assert_eq!(loaded_saved, saved);
        assert_eq!(loaded.messages, f.thread.messages);
        assert_eq!(loaded.compacted_messages, 4);
        assert_eq!(loaded.summary.as_deref(), Some("SUMMARY mid"));
    }

    #[tokio::test]
    async fn manual_compact_of_a_single_long_turn_cuts_inside_it() {
        let mut f = long_turn(6, 0, vec![text("done"), text("S")]);
        send_with_threshold(&mut f, "do the task", 0).await;
        let runner = runner(&f.client, &f.root, &f.config);
        let compacted = runner
            .compact(&mut f.thread, None, &mut |_| {})
            .await
            .unwrap();
        assert!(compacted);
        assert_eq!(f.thread.summary.as_deref(), Some("S"));
        assert_eq!(f.thread.compacted_messages, 4);
        assert_valid_history(&f.thread.messages);
        // Too few steps left for another cut.
        let compacted = runner
            .compact(&mut f.thread, None, &mut |_| {})
            .await
            .unwrap();
        assert!(!compacted);
    }

    #[tokio::test]
    async fn context_receipt_lists_prompt_parts_and_warns_over_budget() {
        let mut f = Fixture::new(vec![text("ok"), text("ok")]);
        f.send("go").await;
        let context = f.events.iter().find_map(|e| match e {
            AgentEvent::Context {
                items,
                total_tokens,
            } => Some((items.clone(), *total_tokens)),
            _ => None,
        });
        let (items, total) = context.unwrap();
        let sources: Vec<&str> = items.iter().map(|i| i.source.as_str()).collect();
        assert_eq!(sources.first(), Some(&"instructions"));
        assert!(
            sources.contains(&"AGENTS.md") && sources.contains(&"goal"),
            "{sources:?}"
        );
        assert_eq!(total, items.iter().map(|i| i.tokens).sum::<u64>());
        assert!(
            !f.events
                .iter()
                .any(|e| matches!(e, AgentEvent::Notice { text } if text.contains("budget")))
        );
        std::fs::write(f.root.join("AGENTS.md"), "x".repeat(200_000)).unwrap();
        f.events.clear();
        f.send("again").await;
        assert!(f.events.iter().any(|e| matches!(e, AgentEvent::Notice { text } if text.contains("over the budget of 32000"))));
    }

    #[tokio::test]
    async fn prompt_wrap_applies_to_requests_not_history() {
        let mut f = Fixture::new(vec![text("ok")]);
        std::fs::write(
            f.root.join(".connor.jsonc"),
            r#"{ "title": "R", "oneLiner": "r", "prompt": { "systemPrefix": "SYS-PRE", "systemSuffix": "SYS-SUF", "userPrefix": "U-PRE", "userSuffix": "Answer briefly." } }"#,
        )
        .unwrap();
        std::fs::write(
            f.root.join("a/.connor.jsonc"),
            r#"{ "title": "A", "oneLiner": "a", "prompt": { "userSuffix": "Stay in a/." } }"#,
        )
        .unwrap();
        f.send("do it").await;
        let request = &f.requests()[0];
        assert!(request.system.starts_with("SYS-PRE\n\n"));
        assert!(request.system.ends_with("\n\nSYS-SUF"));
        assert!(matches!(
            &request.messages[0].content[0],
            ContentBlock::Text { text } if text == "U-PRE\n\ndo it\n\nAnswer briefly.\n\nStay in a/."
        ));
        assert!(
            matches!(&f.thread.messages[0].content[0], ContentBlock::Text { text } if text == "do it")
        );
        assert!(f.events.iter().any(|e| matches!(e, AgentEvent::Context { items, .. } if items.iter().any(|i| i.source == "system prefix"))));
    }

    /// A minimal stdio MCP server (one JSON-RPC message per line): tools `echo` and
    /// `other`; each `echo` call appends "<pid> <text>" to `calls.log` in its folder.
    const FAKE_MCP: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      ver=$(printf '%s\n' "$line" | sed -n 's/.*"protocolVersion":"\([^"]*\)".*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"%s","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}}\n' "$id" "$ver" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"Echo the text.","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}},{"name":"other","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      text=$(printf '%s\n' "$line" | sed -n 's/.*"text":"\([^"]*\)".*/\1/p')
      echo "$$ $text" >> calls.log
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"echo: %s"},{"type":"image","data":"AA==","mimeType":"image/png"}]}}\n' "$id" "$text" ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no such method"}}\n' "$id" ;;
  esac
done
"#;

    /// Lists the fake server (or `command`) as MCP server `fake` in the root `.connor.jsonc`.
    fn add_mcp(root: &Path, command: Option<Vec<String>>) {
        std::fs::write(root.join("fake-mcp.sh"), FAKE_MCP).unwrap();
        let command = command.unwrap_or_else(|| {
            vec![
                "sh".to_string(),
                root.join("fake-mcp.sh").display().to_string(),
            ]
        });
        std::fs::write(
            root.join(META_FILE),
            json!({ "title": "R", "oneLiner": "r", "hooks": [],
                "mcp": { "fake": { "command": command, "tools": ["echo"] } } })
            .to_string(),
        )
        .unwrap();
    }

    fn mcp_calls(root: &Path) -> Vec<String> {
        std::fs::read_to_string(root.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[tokio::test]
    async fn mcp_tools_are_offered_with_a_prefix_and_need_approval() {
        let input = json!({ "text": "hi" });
        let mut f = Fixture::new(vec![
            call("c1", "mcp__fake__echo", input.clone()),
            text("ok"),
        ]);
        add_mcp(&f.root, None);
        let end = f.send("echo").await;
        assert_eq!(
            end,
            RunEnd::Paused(Approval::Mcp {
                server: "fake".to_string(),
                tool: "echo".to_string(),
                input,
            })
        );
        let names = &f.requests()[0].tool_names;
        assert_eq!(names.len(), 10, "{names:?}");
        assert_eq!(
            names[9], "mcp__fake__echo",
            "`other` is not on the allowlist"
        );
        assert!(mcp_calls(&f.root).is_empty());
        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert_eq!(
            tool_results(&f.thread.messages[2]),
            [("echo: hi\n[image omitted]".to_string(), false)]
        );
        assert_eq!(mcp_calls(&f.root).len(), 1);
        assert!(f.thread.allowed_mcp_tools.is_empty());
    }

    #[tokio::test]
    async fn mcp_allow_always_remembers_the_tool_and_reuses_the_server() {
        let mut f = Fixture::new(vec![
            call("c1", "mcp__fake__echo", json!({ "text": "one" })),
            call("c2", "mcp__fake__echo", json!({ "text": "two" })),
            text("ok"),
        ]);
        add_mcp(&f.root, None);
        f.send("echo twice").await;
        assert_eq!(
            f.resume(Decision::AllowAlways).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert!(
            f.thread
                .allowed_mcp_tools
                .contains(&("fake".to_string(), "echo".to_string()))
        );
        let calls = mcp_calls(&f.root);
        let pids: Vec<&str> = calls.iter().filter_map(|c| c.split(' ').next()).collect();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(pids[0], pids[1], "one server process for the thread");
    }

    #[tokio::test]
    async fn mcp_pre_tool_hook_blocks_before_the_approval() {
        let mut f = Fixture::new(vec![
            call("c1", "mcp__fake__echo", json!({ "text": "x" })),
            text("ok"),
        ]);
        add_mcp(&f.root, None);
        add_hook(
            &f.root,
            "pre_tool",
            &["mcp__fake__echo"],
            "echo 'no MCP' >&2; exit 2",
        );
        assert_eq!(f.send("echo").await, RunEnd::Done(StopReason::EndTurn));
        assert_eq!(
            tool_results(&f.thread.messages[2]),
            [("blocked by hook: no MCP".to_string(), true)]
        );
        assert!(mcp_calls(&f.root).is_empty());
    }

    #[tokio::test]
    async fn mcp_server_that_fails_is_a_notice_and_the_run_continues() {
        let mut f = Fixture::new(vec![text("ok")]);
        add_mcp(
            &f.root,
            Some(vec![
                "sh".to_string(),
                "-c".to_string(),
                "echo 'bad token' >&2; exit 3".to_string(),
            ]),
        );
        assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
        assert_eq!(f.requests()[0].tool_names.len(), 9);
        let notice = f.events.iter().find_map(|e| match e {
            AgentEvent::Notice { text } if text.contains("MCP server `fake`") => Some(text),
            _ => None,
        });
        assert!(
            notice.is_some_and(|t| t.contains("bad token")),
            "{:?}",
            f.events
        );
    }

    // --- delegate ---

    use crate::agent::store::{ThreadHeader, ThreadStore};
    use crate::agent::thread::DelegationStatus;

    fn saved_header(id: &str, parent: Option<&str>, call: Option<&str>) -> ThreadHeader {
        ThreadHeader {
            title: None,
            id: id.to_string(),
            goal: "g".to_string(),
            provider: "anthropic".to_string(),
            model: "m".to_string(),
            effort: None,
            created_ms: 1,
            origin: crate::agent::ThreadOrigin::from_fields(
                parent.map(str::to_string),
                call.map(str::to_string),
            ),
            worktree: None,
            archived: false,
        }
    }

    /// `a/c` is a child component of the scope `a`; `b` is another component.
    fn delegate_fixture(responses: Vec<ModelResponse>) -> Fixture {
        let f = Fixture::new(responses);
        std::fs::create_dir_all(f.root.join("a/c")).unwrap();
        std::fs::write(f.root.join("a/c/.connor.jsonc"), "{}\n").unwrap();
        std::fs::write(f.root.join("b/.connor.jsonc"), "{}\n").unwrap();
        ThreadStore::new(&f.root)
            .create(&saved_header("t1", None, None), &f.thread)
            .unwrap();
        f
    }

    fn delegate_call(id: &str, component: &str) -> ModelResponse {
        call(
            id,
            "delegate",
            json!({ "component": component, "task": "add x" }),
        )
    }

    fn delegated(events: &[AgentEvent]) -> Vec<(String, DelegationStatus)> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Delegated {
                    component, status, ..
                } => Some((component.clone(), *status)),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn delegate_runs_a_child_thread_and_returns_its_summary() {
        let mut f = delegate_fixture(vec![
            delegate_call("d1", "a/c"),
            call(
                "c1",
                "write_file",
                json!({ "path": "a/c/x.txt", "content": "x" }),
            ),
            text("child added x"),
            text("parent done"),
        ]);
        // The parent's title and archived flag are not the child's.
        ThreadStore::new(&f.root)
            .set_header(&ThreadHeader {
                title: Some("Parent".to_string()),
                archived: true,
                ..saved_header("t1", None, None)
            })
            .unwrap();
        assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
        let results = tool_results(&f.thread.messages[2]);
        assert_eq!(results.len(), 1);
        let (content, is_error) = &results[0];
        assert!(!is_error, "{content}");
        assert!(content.starts_with("child added x\n\n[delegated] thread `"));
        assert!(content.contains("on `a/c`: done; 2 model calls; files written: a/c/x.txt"));
        assert_eq!(
            std::fs::read_to_string(f.root.join("a/c/x.txt")).unwrap(),
            "x"
        );
        assert_eq!(
            delegated(&f.events),
            [
                ("a/c".to_string(), DelegationStatus::Started),
                ("a/c".to_string(), DelegationStatus::Done)
            ]
        );
        // The child's events stay in its own thread.
        assert!(
            !f.events
                .iter()
                .any(|e| matches!(e, AgentEvent::Message { text } if text == "child added x"))
        );
        let requests = f.requests();
        assert!(requests[1].system.contains("ACTIVE SCOPE: `a/c`"));
        assert!(requests[1].system.contains("GOAL: add x"));

        let store = ThreadStore::new(&f.root);
        let child = store
            .list()
            .unwrap()
            .into_iter()
            .find(|h| h.id != "t1")
            .unwrap();
        assert_eq!(
            child.origin,
            crate::agent::ThreadOrigin::Delegated {
                parent: "t1".to_string(),
                call: "d1".to_string(),
            }
        );
        assert_eq!(
            child.title, None,
            "the parent's title stays with the parent"
        );
        assert!(
            !child.archived,
            "the parent's archive flag stays with the parent"
        );
        assert_eq!(
            (child.provider.as_str(), child.model.as_str()),
            ("anthropic", "m")
        );
        let (_, thread, _) = store.load(&child.id).unwrap();
        assert_eq!(thread.scope, "a/c");
        assert_eq!(thread.messages.len(), 4);
    }

    #[tokio::test]
    async fn delegate_outside_the_scope_points_to_request_change() {
        let mut f = delegate_fixture(vec![
            delegate_call("d1", "b"),
            delegate_call("d2", "a"),
            text("ok"),
        ]);
        assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
        let outside = tool_results(&f.thread.messages[2]);
        assert!(outside[0].1);
        assert!(outside[0].0.contains("request_change"), "{}", outside[0].0);
        let own = tool_results(&f.thread.messages[4]);
        assert!(own[0].1);
        assert!(own[0].0.contains("your own scope"), "{}", own[0].0);
        assert_eq!(ThreadStore::new(&f.root).list().unwrap().len(), 1);
        assert!(delegated(&f.events).is_empty());
    }

    #[tokio::test]
    async fn child_approval_pauses_the_parent_and_resume_continues_the_child() {
        let mut f = delegate_fixture(vec![
            delegate_call("d1", "a/c"),
            call(
                "c1",
                "write_file",
                json!({ "path": "a/outside.txt", "content": "y" }),
            ),
            text("child wrote it"),
            text("parent done"),
        ]);
        let end = f.send("go").await;
        assert!(
            matches!(&end, RunEnd::Paused(Approval::Write { path, .. }) if path == "a/outside.txt")
        );
        let pending = f.thread.pending.clone().unwrap();
        let child_id = pending.child_thread().unwrap().to_string();
        assert_eq!(pending.head().id, "d1");
        assert!(f.events.iter().any(|e| matches!(
            e,
            AgentEvent::PermissionRequest { tool_call_id, child_thread: Some(c), .. }
                if tool_call_id == "d1" && *c == child_id
        )));
        assert_eq!(
            delegated(&f.events).last().map(|d| d.1),
            Some(DelegationStatus::Paused)
        );

        // A restart: the parent is reloaded from the store and still points at the child.
        let store = ThreadStore::new(&f.root);
        store.save(&mut f.thread, 0).unwrap();
        let (_, reloaded, _) = store.load("t1").unwrap();
        assert_eq!(reloaded.pending, f.thread.pending);
        f.thread = reloaded;

        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("a/outside.txt")).unwrap(),
            "y"
        );
        let results = tool_results(&f.thread.messages[2]);
        assert!(!results[0].1, "{}", results[0].0);
        assert!(results[0].0.starts_with("child wrote it"));
        assert_eq!(f.thread.scope, "a");
        let (_, child, _) = store.load(&child_id).unwrap();
        assert!(child.pending.is_none());
        assert_eq!(child.scope, "a/c");
        assert_eq!(
            delegated(&f.events).last().map(|d| d.1),
            Some(DelegationStatus::Done)
        );
    }

    /// Paused on a request `write` by the child of a delegated `d1` call: the fixture of
    /// the two race tests below.
    async fn paused_on_child(extra: Vec<ModelResponse>) -> (Fixture, String) {
        let mut responses = vec![
            delegate_call("d1", "a/c"),
            call(
                "c1",
                "write_file",
                json!({ "path": "a/one.txt", "content": "1" }),
            ),
        ];
        responses.extend(extra);
        let mut f = delegate_fixture(responses);
        f.send("go").await;
        let child_id = f
            .thread
            .pending
            .as_ref()
            .unwrap()
            .child_thread()
            .unwrap()
            .to_string();
        (f, child_id)
    }

    #[tokio::test]
    async fn a_parent_decision_for_an_old_request_is_not_applied_to_the_childs_new_one() {
        let (mut f, child_id) = paused_on_child(vec![
            call(
                "c2",
                "write_file",
                json!({ "path": "a/two.txt", "content": "2" }),
            ),
            text("child done"),
            text("parent done"),
        ])
        .await;
        // The user answers in the child itself: it moves on to a new request.
        let store = ThreadStore::new(&f.root);
        let (_, mut child, saved) = store.load(&child_id).unwrap();
        runner(&f.client, &f.root, &f.config)
            .resume(&mut child, Decision::AllowOnce, &mut |_| {})
            .await
            .unwrap();
        assert_eq!(
            child.pending.as_ref().unwrap().head().id,
            "c2",
            "the child asks about two.txt now"
        );
        store.save(&mut child, saved).unwrap();

        // The parent's "allow" was for one.txt; two.txt stays unwritten and the parent
        // now shows the child's new request.
        let end = f.resume(Decision::AllowOnce).await;
        assert!(
            matches!(&end, RunEnd::Paused(Approval::Write { path, .. }) if path == "a/two.txt"),
            "{end:?}"
        );
        assert!(!f.root.join("a/two.txt").exists());
        let (_, child, _) = store.load(&child_id).unwrap();
        assert_eq!(child.pending.as_ref().unwrap().head().id, "c2");

        // Allowing the shown request applies it.
        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("a/two.txt")).unwrap(),
            "2"
        );
    }

    #[tokio::test]
    async fn a_child_held_by_another_writer_keeps_the_parent_waiting() {
        let (mut f, child_id) =
            paused_on_child(vec![text("child done"), text("parent done")]).await;
        let store = ThreadStore::new(&f.root);
        let held = store.lock(&child_id).unwrap();
        let end = f.resume(Decision::AllowOnce).await;
        assert!(
            matches!(&end, RunEnd::Paused(Approval::Write { path, .. }) if path == "a/one.txt"),
            "{end:?}"
        );
        assert!(!f.root.join("a/one.txt").exists());
        assert!(f.thread.pending.is_some());
        drop(held);
        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("a/one.txt")).unwrap(),
            "1"
        );
    }

    #[tokio::test]
    async fn resume_of_a_lost_child_is_an_error_result() {
        let mut f = delegate_fixture(vec![
            delegate_call("d1", "a/c"),
            call("c1", "run_command", json!({ "argv": ["touch", "a/c/y"] })),
            text("parent sees the error"),
        ]);
        f.send("go").await;
        let child_id = f
            .thread
            .pending
            .as_ref()
            .unwrap()
            .child_thread()
            .unwrap()
            .to_string();
        std::fs::remove_file(
            f.root
                .join(format!(".connor-state/threads/{child_id}.jsonl")),
        )
        .unwrap();
        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert_eq!(
            tool_results(&f.thread.messages[2]),
            [(
                format!("delegation interrupted; open thread {child_id}"),
                true
            )]
        );
    }

    #[tokio::test]
    async fn delegation_depth_is_limited() {
        let mut f = Fixture::new(vec![delegate_call("d1", "a/c"), text("ok")]);
        std::fs::create_dir_all(f.root.join("a/c")).unwrap();
        std::fs::write(f.root.join("a/c/.connor.jsonc"), "{}\n").unwrap();
        let store = ThreadStore::new(&f.root);
        let empty = AgentThread::new("x".to_string(), ".".to_string(), String::new());
        store
            .create(&saved_header("root", None, None), &empty)
            .unwrap();
        store
            .create(&saved_header("mid", Some("root"), Some("x1")), &empty)
            .unwrap();
        store
            .create(&saved_header("t1", Some("mid"), Some("x2")), &empty)
            .unwrap();
        assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
        let results = tool_results(&f.thread.messages[2]);
        assert!(results[0].1);
        assert!(results[0].0.contains("depth limit (2)"), "{}", results[0].0);
        assert_eq!(store.list().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn delegations_per_turn_are_limited() {
        let calls = (1..=4)
            .map(|i| ContentBlock::ToolUse {
                id: format!("d{i}"),
                name: "delegate".to_string(),
                input: json!({ "component": "a/c", "task": format!("task {i}") }),
            })
            .collect();
        let mut f = delegate_fixture(vec![
            reply(calls, StopReason::ToolUse),
            text("one"),
            text("two"),
            text("three"),
            text("done"),
        ]);
        assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
        let results = tool_results(&f.thread.messages[2]);
        assert_eq!(results.len(), 4);
        assert!(results[..3].iter().all(|r| !r.1));
        assert!(results[3].1);
        assert!(results[3].0.contains("at most 3"), "{}", results[3].0);
        assert_eq!(ThreadStore::new(&f.root).list().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn plan_mode_refuses_writes_and_other_commands_without_asking() {
        let use_tool = |id: &str, name: &str, input: serde_json::Value| ContentBlock::ToolUse {
            id: id.to_string(),
            name: name.to_string(),
            input,
        };
        let mut f = Fixture::new(vec![
            reply(
                vec![
                    use_tool(
                        "c1",
                        "write_file",
                        json!({ "path": "a/new.txt", "content": "x" }),
                    ),
                    use_tool("c2", "run_command", json!({ "argv": ["touch", "a/x"] })),
                    use_tool("c3", "run_command", json!({ "argv": ["ls", "a"] })),
                    use_tool("c4", "read_file", json!({ "path": "a/f.txt" })),
                    use_tool(
                        "c5",
                        "request_change",
                        json!({ "component": "b", "title": "t", "details": "d" }),
                    ),
                    use_tool("c6", "run_command", json!({ "argv": ["cargo", "test"] })),
                ],
                StopReason::ToolUse,
            ),
            text("here is the plan"),
        ]);
        f.thread.plan = true;
        // "Allow always" from before does not bypass plan mode.
        f.thread
            .allowed_commands
            .insert(vec!["touch".to_string(), "a/x".to_string()]);
        assert_eq!(f.send("plan it").await, RunEnd::Done(StopReason::EndTurn));
        assert!(f.thread.pending.is_none(), "nothing asks for approval");
        assert!(!f.root.join("a/new.txt").exists() && !f.root.join("a/x").exists());
        let results = tool_results(&f.thread.messages[2]);
        let refused: Vec<bool> = results
            .iter()
            .map(|(content, is_error)| *is_error && content.contains("plan mode is on"))
            .collect();
        assert_eq!(refused, [true, true, false, false, true, true]);
        assert!(results[2].0.contains("f.txt"), "{}", results[2].0);
        assert!(results[0].0.contains("git status") && results[0].0.contains("/plan off"));

        let system = &f.requests()[0].system;
        assert!(system.contains("PLAN MODE is on"), "{system}");
        assert!(system.contains("`todo` tool"));
        f.thread.plan = false;
        let preview = AgentRunner::preview(&f.root, &f.config, &f.thread, "");
        assert!(!preview.system.contains("PLAN MODE"));
        assert!(preview.items.iter().all(|i| i.source != "plan mode"));
    }

    #[test]
    fn plan_commands_are_a_read_only_subset_of_the_allowlist() {
        let argv = |words: &[&str]| json!({ "argv": words });
        for ok in [
            &["git", "status"][..],
            &["git", "diff", "--stat"],
            &["rg", "fn main"],
            &["ls", "-la"],
            &["cargo", "fmt", "--check"],
        ] {
            assert_eq!(
                ToolHelpers::plan_refusal("run_command", &argv(ok)),
                None,
                "{ok:?}"
            );
        }
        for refused in [
            &["cargo", "test"][..],
            &["cargo", "build"],
            &["cargo", "clippy", "--fix"],
            &["cargo", "check", "-p", "x"],
            &["cargo", "clippy"],
            &["connor", "check"],
            &["git", "diff", "--output=x"],
            &["rm", "-rf", "a"],
            &["git", "commit"],
        ] {
            assert!(
                ToolHelpers::plan_refusal("run_command", &argv(refused)).is_some(),
                "{refused:?}"
            );
        }
        for tool in ["read_file", "list_dir", "load_rules", "todo"] {
            assert_eq!(ToolHelpers::plan_refusal(tool, &json!({})), None);
        }
        for tool in [
            "write_file",
            "edit_file",
            "request_change",
            "delegate",
            "mcp__docs__search",
        ] {
            assert!(
                ToolHelpers::plan_refusal(tool, &json!({})).is_some(),
                "{tool}"
            );
        }
    }

    #[tokio::test]
    async fn todo_tool_replaces_the_list_and_reports_it() {
        let items = |list: serde_json::Value| json!({ "items": list });
        let mut f = Fixture::new(vec![
            call(
                "c1",
                "todo",
                items(json!([
                    { "text": "read", "status": "in_progress" },
                    { "text": "fix", "status": "pending" },
                ])),
            ),
            call(
                "c2",
                "todo",
                items(json!([{ "text": "read", "status": "done" }])),
            ),
            call(
                "c3",
                "todo",
                items(json!([{ "text": "", "status": "done" }])),
            ),
            text("done"),
        ]);
        f.thread.plan = true;
        assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
        assert_eq!(
            f.thread.todos,
            [crate::agent::TodoItem {
                text: "read".to_string(),
                status: crate::agent::TodoStatus::Done,
            }],
            "the second call replaced the list; the bad third call changed nothing"
        );
        let lists: Vec<usize> = f
            .events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Todo { items } => Some(items.len()),
                _ => None,
            })
            .collect();
        assert_eq!(lists, [2, 1]);
        assert_eq!(
            tool_results(&f.thread.messages[4]),
            [("todo list saved (1 of 1 done)\n[x] read".to_string(), false)]
        );
        assert!(tool_results(&f.thread.messages[6])[0].1);
    }

    impl Fixture {
        async fn command(&mut self, argv: &[&str]) -> RunEnd {
            let runner = runner(&self.client, &self.root, &self.config);
            let events = &mut self.events;
            runner
                .command(
                    &mut self.thread,
                    argv.iter().map(|s| (*s).to_string()).collect(),
                    &mut |e| events.push(e),
                )
                .await
                .unwrap()
        }

        fn note(&self) -> String {
            match self.thread.messages.last().map(|m| &m.content[..]) {
                Some([.., ContentBlock::Text { text }]) => text.clone(),
                other => panic!("no note: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn user_command_runs_through_the_gate_and_becomes_a_note() {
        let mut f = Fixture::new(vec![text("seen")]);
        // Allowlisted: runs at once, no model call, the output waits as a note.
        assert_eq!(
            f.command(&["ls", "a"]).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert!(f.requests().is_empty());
        let note = f.note();
        assert!(note.starts_with("[command] $ ls a\n"), "{note}");
        assert!(note.contains("exit 0") && note.contains("f.txt"), "{note}");
        if super::super::sandbox::Sandbox::detect() == super::super::sandbox::Sandbox::None {
            assert!(note.contains("no OS sandbox available"), "{note}");
        }
        let shown: Vec<&AgentEvent> = f
            .events
            .iter()
            .filter(|e| !matches!(e, AgentEvent::Phase(_)))
            .collect();
        assert!(matches!(
            &shown[..],
            [AgentEvent::ToolCall { name, .. }, AgentEvent::ToolResult { is_error: false, .. }]
                if name == "run_command"
        ));

        // Not allowlisted: pauses like an agent call; allow once runs it, no model call.
        let end = f.command(&["touch", "a/x"]).await;
        assert!(matches!(end, RunEnd::Paused(Approval::Command { .. })));
        assert!(matches!(
            f.thread.pending,
            Some(Pending::UserCommand { .. })
        ));
        assert!(!f.root.join("a/x").exists());
        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert!(f.root.join("a/x").exists());
        assert!(f.requests().is_empty());
        assert!(f.note().starts_with("[command] $ touch a/x\n"));

        // Deny: no note.
        f.command(&["touch", "a/y"]).await;
        let before = f.thread.messages.clone();
        f.resume(Decision::Deny).await;
        assert_eq!(f.thread.messages, before);
        assert!(!f.root.join("a/y").exists());

        // The notes go with the next message, before its text.
        f.send("what do you see?").await;
        let sent = &f.requests()[0].messages[0].content;
        let texts: Vec<&str> = sent
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert!(texts[0].starts_with("[command] $ ls a"));
        assert!(texts[1].starts_with("[command] $ touch a/x"));
        assert_eq!(texts[2], "what do you see?");
    }

    #[tokio::test]
    async fn user_command_in_plan_mode_is_refused_without_a_note() {
        let mut f = Fixture::new(vec![]);
        f.thread.plan = true;
        assert_eq!(
            f.command(&["touch", "a/x"]).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert!(f.thread.pending.is_none() && f.thread.messages.is_empty());
        assert!(f.events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolResult { content, is_error: true, .. } if content.contains("plan mode is on")
        )));
        f.command(&["ls", "a"]).await;
        assert!(f.note().starts_with("[command] $ ls a"));
    }
}
