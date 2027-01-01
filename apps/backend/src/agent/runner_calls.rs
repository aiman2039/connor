//! What goes around one tool call: the hooks before and after it, and the approvals while
//! it runs.

use super::*;
use crate::agent::web_tool::WebToolHelpers;

impl AgentRunner<'_> {
    /// Runs a call until it ends or needs the user. In `permissions: auto` (#848) a call
    /// that needs an approval runs as if the user allowed it once; what `auto` does not
    /// allow goes to the `permission_request` hooks, then to the user. An error: the call
    /// did not finish (a cancel, or a hook said no).
    pub(super) async fn run_gated(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        mcp: &McpTools,
        (call, mut gate): (&ToolCall, Gate),
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<ToolOutcome, String> {
        let cancel = thread.cancel.clone();
        loop {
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
                () = cancelled => return Err(format!("not finished: {CANCELLED}")),
                outcome = work => outcome,
            };
            let ToolOutcome::NeedsApproval(approval) = &outcome else {
                return Ok(outcome);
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
                PermissionAnswer::Allow => gate = retry.unwrap_or(Gate::Approved),
                PermissionAnswer::Deny(reason) => {
                    return Err(format!("blocked by hook: {reason}"));
                }
                PermissionAnswer::Ask => return Ok(outcome),
            }
        }
    }

    /// What stops a call before it runs: plan mode (when `plan` is set) or a `pre_tool`
    /// hook (when `pre_hooks` is set). `None` when it may run.
    pub(super) async fn before_call(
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
    pub(super) async fn after_call(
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
}
