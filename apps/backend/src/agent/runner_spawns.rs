//! Consecutive `spawn_thread` calls of a lead run at the same time: each child gets its own
//! git worktree and branch and runs in the background, so the lead's calls return as soon
//! as the children exist. Plan mode and `pre_tool` hooks apply to each call first, in call
//! order; the `post_tool` hooks and the results follow in call order. The working threads
//! of the lead count: a call that finds the limit waits for a spawn that is in flight, then
//! looks again, and is refused when the children still work.

use std::sync::{Mutex, PoisonError};

use tokio::sync::Notify;

use super::thread_tools::SPAWN_MAX_WORKING;
use super::*;

/// Consecutive `spawn_thread` calls at the start of a step.
pub(super) struct SpawnBatch;

impl SpawnBatch {
    /// How many calls at the start of `calls` are `spawn_thread` calls that did not run
    /// with an earlier paused step.
    pub(super) fn len(calls: &[ToolCall], ahead: &[Ahead]) -> usize {
        calls
            .iter()
            .take_while(|call| {
                call.name == "spawn_thread" && !ahead.iter().any(|a| a.call_id() == call.id)
            })
            .count()
    }
}

/// The spawns of one batch that are in flight; a spawn that did not start a working child
/// does not hold its place once it ends.
#[derive(Default)]
struct SpawnSlots {
    in_flight: Mutex<usize>,
    ready: Notify,
}

impl SpawnSlots {
    /// Takes a place for the lead's working budget, or waits for an in-flight spawn to end
    /// (its child counts in the rows then, or not if it already ended). `Err` is the refusal
    /// when the spawning children fill the budget; `Ok(None)` when the host keeps no rows.
    async fn take(
        &self,
        live: impl Fn() -> Option<usize>,
    ) -> Result<Option<SlotGuard<'_>>, String> {
        loop {
            let notified = self.ready.notified();
            tokio::pin!(notified);
            // Armed first, so a release between the check and the wait is not lost.
            notified.as_mut().enable();
            {
                let mut in_flight = self
                    .in_flight
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                match live() {
                    None => return Ok(None),
                    Some(running) if running + *in_flight < SPAWN_MAX_WORKING => {
                        *in_flight += 1;
                        return Ok(Some(SlotGuard(self)));
                    }
                    // No spawn can free a place any more.
                    Some(running) if *in_flight == 0 => {
                        return Err(ThreadTools::working_refusal(running));
                    }
                    Some(_) => {}
                }
            }
            notified.await;
        }
    }

    fn release(&self) {
        *self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner) -= 1;
        self.ready.notify_waiters();
    }
}

/// Holds a place of [`SpawnSlots`] while its spawn runs, also when it is cancelled.
struct SlotGuard<'a>(&'a SpawnSlots);

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl AgentRunner<'_> {
    /// Runs the calls of a [`SpawnBatch`] at the same time; the results keep call order.
    pub(super) async fn run_spawns(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        calls: &[ToolCall],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Vec<ContentBlock> {
        let mut early: Vec<Option<String>> = Vec::with_capacity(calls.len());
        for call in calls {
            early.push(if thread.cancel_requested() {
                Some(format!("not run: {CANCELLED}"))
            } else {
                self.capture_gate_baseline(thread, call).await;
                self.before_call(thread, hooks, call, (true, true), on_event)
                    .await
            });
        }
        let slots = SpawnSlots::default();
        let ran = {
            let lead: &AgentThread = thread;
            let slots = &slots;
            let starts = calls.iter().zip(&early).filter(|(_, slot)| slot.is_none());
            let futures = starts.map(|(call, _)| async move {
                let _slot = match slots.take(|| self.live_running(lead)).await {
                    Ok(slot) => slot,
                    Err(refusal) => return (refusal, true),
                };
                match self.lead_call(lead, call) {
                    Ok(lead) => match lead.run().await {
                        Ok(content) => (content, false),
                        Err(err) => (err, true),
                    },
                    Err(err) => (err, true),
                }
            });
            futures_util::future::join_all(futures).await
        };
        let mut ran = ran.into_iter();
        let mut results = Vec::with_capacity(calls.len());
        for (call, slot) in calls.iter().zip(early) {
            let (content, is_error) = if let Some(reason) = slot {
                (reason, true)
            } else {
                let (mut content, is_error) = ran
                    .next()
                    .unwrap_or_else(|| ("the child did not start".to_string(), true));
                Self::note_local_rules(self.workspace_root, thread, call, &mut content, is_error);
                self.after_call(thread, hooks, call, (&mut content, is_error), on_event)
                    .await;
                (content, is_error)
            };
            results.push(Self::finish_call(call, (content, is_error), on_event));
        }
        results
    }

    /// How many children of the lead work or wait for approval now; `None` when the host
    /// keeps no rows (the check of the call applies then).
    fn live_running(&self, thread: &AgentThread) -> Option<usize> {
        let rows = self.threads?.rows().ok()?;
        let children = ThreadTools::children(&rows, &thread.id);
        Some(children.iter().filter(|row| row.runs()).count())
    }
}
