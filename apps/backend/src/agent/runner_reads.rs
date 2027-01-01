//! Consecutive read-only tool calls (`ToolHelpers::runs_in_parallel`) run at the same
//! time. Plan mode, `pre_tool` and `post_tool` hooks and the cancel apply to each call as
//! before; the results keep call order.

use tokio::task::JoinSet;

use super::*;
use crate::agent::web_tool::WEB_TOOL;

/// One call of a batch: its result once known, and whether the tool ran (then its
/// `post_tool` hooks run).
struct ReadSlot {
    result: Option<(String, bool)>,
    ran: bool,
}

impl AgentRunner<'_> {
    /// How many calls at the start of `calls` only read and never ask for approval.
    pub(super) fn reads(&self, thread: &AgentThread, calls: &[ToolCall]) -> usize {
        calls
            .iter()
            .take_while(|call| {
                ToolHelpers::runs_in_parallel(&call.name, &call.input)
                    && !self.asks_to_fetch(thread, &call.name)
            })
            .count()
    }

    /// `true` for a `web_fetch` that asks for each new host: `permissions: ask`, and not in
    /// plan mode, where reading never asks.
    pub(super) fn asks_to_fetch(&self, thread: &AgentThread, tool: &str) -> bool {
        tool == WEB_TOOL && self.limits.permissions == PermissionMode::Ask && !thread.plan
    }

    /// Runs `calls` (all read-only, see [`Self::reads`]): the checks before each call in
    /// call order, the tools at the same time, then the `post_tool` hooks and the
    /// results in call order.
    pub(super) async fn run_reads(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        calls: &[ToolCall],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Vec<ContentBlock> {
        let mut slots = Vec::with_capacity(calls.len());
        for call in calls {
            let early = if thread.cancel_requested() {
                Some(format!("not run: {CANCELLED}"))
            } else {
                self.before_call(thread, hooks, call, (true, true), on_event)
                    .await
            };
            slots.push(ReadSlot {
                result: early.map(|reason| (reason, true)),
                ran: false,
            });
        }
        // The reading tools use blocking file I/O, so each runs on its own blocking thread.
        let runtime = tokio::runtime::Handle::current();
        let mut set = JoinSet::new();
        for (index, call) in calls.iter().enumerate() {
            if slots[index].result.is_some() {
                continue;
            }
            let root = self.workspace_root.to_path_buf();
            let scope = thread.scope.clone();
            let thread_id = thread.id.clone();
            let (name, input) = (call.name.clone(), call.input.clone());
            let runtime = runtime.clone();
            set.spawn_blocking(move || {
                let ctx = ToolContext {
                    workspace_root: &root,
                    scope: &scope,
                    thread_id: &thread_id,
                    jobs: None,
                };
                let work = ToolHelpers::execute(&ctx, &name, &input, Gate::Check);
                (index, runtime.block_on(work))
            });
        }
        let cancel = thread.cancel.clone();
        while !set.is_empty() {
            // A cancel stops waiting; the calls still running only read, and their
            // results are dropped.
            let Some(next) = RunCancel::race(cancel.as_ref(), set.join_next()).await else {
                break;
            };
            let Some(Ok((index, outcome))) = next else {
                continue;
            };
            slots[index].ran = true;
            slots[index].result = Some(match outcome {
                ToolOutcome::Done { content, is_error } => (content, is_error),
                ToolOutcome::NeedsApproval(_) => (
                    format!(
                        "`{}` asked for approval, which a reading tool never does",
                        calls[index].name
                    ),
                    true,
                ),
            });
        }
        drop(set);
        let mut results = Vec::with_capacity(calls.len());
        for (call, slot) in calls.iter().zip(slots) {
            let ReadSlot { result, ran } = slot;
            let (mut content, is_error) = result.unwrap_or_else(|| {
                let reason = if thread.cancel_requested() {
                    format!("not finished: {CANCELLED}")
                } else {
                    "the tool stopped without a result".to_string()
                };
                (reason, true)
            });
            if ran {
                Self::note_local_rules(self.workspace_root, thread, call, &mut content, is_error);
                self.after_call(thread, hooks, call, (&mut content, is_error), on_event)
                    .await;
            }
            results.push(Self::finish_call(call, (content, is_error), on_event));
        }
        results
    }
}
