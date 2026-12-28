//! Where the run loop calls the hooks: tool and turn events, permission requests, the
//! start of a session, and the pause that tells the user.

use super::*;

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
