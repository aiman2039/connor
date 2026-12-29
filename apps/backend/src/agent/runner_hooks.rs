//! Where the run loop calls the hooks: tool and turn events, permission requests, the
//! start of a session, and the pause that tells the user.

use super::*;
use crate::agent::{MentionHelpers, MentionInput};
use crate::llm::Role;

/// A call that needs approval, before the user is asked.
pub(super) struct HookedCall<'a> {
    pub call: &'a ToolCall,
    pub approval: &'a Approval,
    /// The gate the call just ran with.
    pub gate: Gate,
}

impl AgentRunner<'_> {
    /// Hooks for the thread's current scope; unreadable `.connor.jsonc` files become notices.
    pub(super) fn hooks(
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

    /// Runs the matching hooks in order until one blocks. A cancel stops them too, and is
    /// never an "allow": the caller does not do what they guard.
    pub(super) async fn fire(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        event: HookEvent,
        tool: Option<&str>,
        extra: Value,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> HookVerdict {
        let payload = HookHelpers::payload(self.workspace_root, thread, extra);
        let mut verdict = HookVerdict::default();
        let cancel = thread.cancel.clone();
        for hook in HookHelpers::matching(hooks, event, tool) {
            let work = HookHelpers::run(self.workspace_root, hook, &payload);
            let Some(result) = RunCancel::race(cancel.as_ref(), work).await else {
                verdict.stop = Some(HookStop::Cancelled);
                break;
            };
            let (outcome, text) = match result {
                HookOutcome::Continue { context: None } | HookOutcome::Allow => continue,
                HookOutcome::Continue { context: Some(c) } => {
                    verdict.contexts.push(c.clone());
                    ("context", c)
                }
                HookOutcome::Block { reason } => {
                    verdict.stop = Some(HookStop::Blocked(reason.clone()));
                    ("block", reason)
                }
                HookOutcome::Failed { reason } => ("failed", reason),
            };
            Self::emit(thread, on_event, HookHelpers::event(hook, outcome, text));
            if verdict.stop.is_some() {
                break;
            }
        }
        verdict
    }

    /// The `permission_request` hooks' answer for a call the user would be asked about. A
    /// hook can allow what `permissions: auto` would (never a protected file, a command one
    /// of the user's `ask` rules names, or one that leaves the sandbox), and nothing the
    /// user already answered. Questions go to the user alone.
    pub(super) async fn ask_hooks(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        HookedCall {
            call,
            approval,
            gate,
        }: HookedCall<'_>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> PermissionAnswer {
        let tool = json!({ "id": call.id, "name": call.name, "input": call.input });
        let ask = HookHelpers::permission(PermissionAsk {
            workspace_root: self.workspace_root,
            hooks,
            tool: &call.name,
            payload: HookHelpers::payload(self.workspace_root, thread, json!({ "tool": tool })),
            approval,
            can_allow: gate == Gate::Check && PermissionMode::Auto.allows(approval),
        });
        let cancel = thread.cancel.clone();
        let Some((answer, events)) = RunCancel::race(cancel.as_ref(), ask).await else {
            return PermissionAnswer::Deny(CANCELLED.to_string());
        };
        for event in events {
            Self::emit(thread, on_event, event);
        }
        answer
    }

    /// Before the first message of the thread in this process: runs the `session_start`
    /// hooks and returns the context they add to the message. `None`: the user cancelled
    /// them; they run again with the next message.
    pub(super) async fn start_session(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Option<Vec<String>> {
        if !HookHelpers::begin_session(self.workspace_root, thread) {
            return Some(Vec::new());
        }
        let new = thread.messages.is_empty() && thread.summary.is_none();
        let source = if new { "new" } else { "resume" };
        let verdict = self
            .fire(
                thread,
                hooks,
                HookEvent::SessionStart,
                None,
                json!({ "source": source }),
                on_event,
            )
            .await;
        if matches!(verdict.stop, Some(HookStop::Cancelled)) {
            HookHelpers::forget_session(self.workspace_root, &thread.id);
            return None;
        }
        Some(verdict.contexts)
    }

    /// Between two steps: puts the messages that the user sent meanwhile into the turn, in
    /// order, each through the `user_prompt_submit` hooks. A block drops only that message.
    /// `false`: the user cancelled; what was not taken stays queued.
    pub(super) async fn take_messages(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> bool {
        let Some(saver) = self.saver else {
            return true;
        };
        while let Some(mut item) = saver.next_message(thread) {
            // The hook lines show after the message, as they do after a sent one.
            let mut lines = Vec::new();
            let extra = json!({ "prompt": item.text });
            let verdict = self
                .fire(
                    thread,
                    hooks,
                    HookEvent::UserPromptSubmit,
                    None,
                    extra,
                    &mut |event| lines.push(event),
                )
                .await;
            let mut blocks = Vec::new();
            let mut attached = None;
            let mut blocked = None;
            match verdict.stop {
                Some(HookStop::Cancelled) => {
                    lines.into_iter().for_each(on_event);
                    return false;
                }
                Some(HookStop::Blocked(reason)) => blocked = Some(reason),
                None => {
                    // The files it mentions go before it, as for a sent message.
                    let mut files = AgentThread::new(
                        thread.id.clone(),
                        thread.scope.clone(),
                        thread.goal.clone(),
                    );
                    let report = MentionHelpers::attach(MentionInput {
                        thread: &mut files,
                        thread_root: self.workspace_root,
                        text: &item.text,
                    });
                    blocks.extend(files.messages.into_iter().flat_map(|m| m.content));
                    attached = report.summary();
                    item.text = report.message;
                    let notes = verdict.contexts.iter().map(|c| format!("[hook] {c}"));
                    blocks.extend(
                        std::iter::once(item.text.clone())
                            .chain(notes)
                            .map(|text| ContentBlock::Text { text }),
                    );
                }
            }
            let sent = !blocks.is_empty();
            let taken = saver.deliver(thread, &item, blocks);
            if taken && sent {
                on_event(AgentEvent::UserMessage {
                    text: item.text.clone(),
                });
            }
            if let Some(text) = attached.filter(|_| taken) {
                Self::emit(thread, on_event, AgentEvent::Notice { text });
            }
            lines.into_iter().for_each(&mut *on_event);
            if let Some(reason) = blocked.filter(|_| taken) {
                let first = item.text.lines().next().unwrap_or_default();
                let text = format!("your message was not sent (\"{first}\"): {reason}");
                Self::emit(thread, on_event, AgentEvent::Notice { text });
            }
        }
        true
    }

    /// What the `pre_compact` hooks want the summary to keep, after the user's own focus.
    pub(super) async fn compact_focus(
        &self,
        thread: &mut AgentThread,
        focus: Option<&str>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Option<String> {
        // Warnings about unreadable files were shown when the run started.
        let (hooks, _) = HookHelpers::collect(self.workspace_root, &thread.scope);
        let extra = json!({ "focus": focus, "contextTokens": thread.context_tokens });
        let verdict = self
            .fire(thread, &hooks, HookEvent::PreCompact, None, extra, on_event)
            .await;
        let parts: Vec<String> = focus
            .map(str::to_string)
            .into_iter()
            .chain(verdict.contexts)
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    /// Stores what the run waits for, tells the frontend and the `notification` hooks, and
    /// returns the request.
    pub(super) fn pause(
        &self,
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
        // A delegated child told its hooks itself.
        if pending.child_thread().is_none() {
            let (hooks, _) = HookHelpers::collect(self.workspace_root, &thread.scope);
            let payload = HookHelpers::payload(self.workspace_root, thread, Value::Null);
            HookHelpers::notify(self.workspace_root, &hooks, (payload, &approval));
        }
        thread.step_results.clear();
        thread.pending = Some(pending);
        Ok(approval)
    }
}

/// Why the wait at the end of a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JobWait {
    /// No command goes on, or the user stopped the run: the turn ends.
    Over,
    /// The user wrote a message.
    Message,
    /// A command ended.
    Ended,
}

impl AgentRunner<'_> {
    /// The model ended its turn: waits while commands go on in the background, until there
    /// is something to tell it.
    pub(super) async fn wait_for_jobs(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> JobWait {
        let Some(jobs) = thread.jobs.clone() else {
            return JobWait::Over;
        };
        let cancel = thread.cancel.clone();
        loop {
            let ended = jobs.take_ended();
            if !ended.is_empty() {
                let told: Vec<String> = ended.iter().map(JobTools::text).collect();
                let names: Vec<String> = ended
                    .iter()
                    .map(|j| format!("`{}`: {}", j.name, j.ended.as_deref().unwrap_or_default()))
                    .collect();
                on_event(JobTools::event(&jobs, false));
                let text = format!("ended in the background: {}", names.join(", "));
                Self::emit(thread, on_event, AgentEvent::Notice { text });
                thread.push_user_blocks(vec![ContentBlock::Text {
                    text: format!("[background] A command ended:\n{}", told.join("\n\n")),
                }]);
                return JobWait::Ended;
            }
            if jobs.running().is_empty() {
                return JobWait::Over;
            }
            on_event(JobTools::event(&jobs, true));
            let message = async {
                match self.saver {
                    Some(saver) => saver.message_waits(thread).await,
                    None => std::future::pending().await,
                }
            };
            let news = async {
                tokio::select! {
                    () = message => true,
                    () = jobs.news() => false,
                }
            };
            let heard = RunCancel::race(cancel.as_ref(), news).await;
            if heard == Some(false) {
                continue;
            }
            if heard.is_none() || !self.take_messages(thread, hooks, on_event).await {
                Self::stop_jobs(thread, on_event);
                return JobWait::Over;
            }
            // A hook can drop the message: then there is nothing to tell.
            if thread.messages.last().is_some_and(|m| m.role == Role::User) {
                on_event(JobTools::event(&jobs, false));
                return JobWait::Message;
            }
        }
    }

    /// Stops the commands that still run and says which.
    pub fn stop_jobs(thread: &mut AgentThread, on_event: &mut (dyn FnMut(AgentEvent) + Send)) {
        let Some(jobs) = thread.jobs.clone() else {
            return;
        };
        let stopped = jobs.stop_all();
        if stopped.is_empty() {
            return;
        }
        on_event(JobTools::event(&jobs, false));
        let names: Vec<String> = stopped.iter().map(|j| format!("`{}`", j.name)).collect();
        let text = format!("stopped in the background: {}", names.join(", "));
        Self::emit(thread, on_event, AgentEvent::Notice { text });
    }
}
