//! Consecutive `delegate` calls whose target components do not overlap (neither is the
//! other or inside it) run at the same time: each child thread writes only inside its
//! own component, so they cannot collect each other's writes. Overlapping targets run
//! one after the other. Plan mode and `pre_tool` hooks apply to each call first, in call
//! order; the `post_tool` hooks and the results follow in call order.
//!
//! A child that asks for approval does not stop the others: they run to their end or to
//! their own request. The caller then pauses on the first request in call order; the
//! results of the later calls and the later children that wait are kept in the pending
//! step ([`Ahead`]), so they survive a restart, and each waiting child's request is asked
//! in turn when the run reaches its call. When the user cancels, nothing is asked: each
//! waiting child ends as cancelled.

use std::sync::{Mutex, PoisonError};

use super::*;

pub(super) struct DelegateBatch;

/// How one `delegate` call of a batch ended: its result, or the request of its child.
pub(super) enum BatchEnd {
    Done(ContentBlock),
    Paused(Approval, ChildRef),
}

impl DelegateBatch {
    /// How many calls at the start of `calls` are `delegate` calls to valid components
    /// that do not overlap each other. Calls that already ran (`ahead`) end the batch.
    pub(super) fn len(
        root: &Path,
        thread: &AgentThread,
        calls: &[ToolCall],
        ahead: &[Ahead],
    ) -> usize {
        let ctx = ToolContext {
            workspace_root: root,
            scope: &thread.scope,
            thread_id: &thread.id,
            jobs: None,
        };
        let mut targets: Vec<String> = Vec::new();
        for call in calls {
            if call.name != "delegate" || ahead.iter().any(|a| a.call_id() == call.id) {
                break;
            }
            let Some(raw) = call.input.get("component").and_then(Value::as_str) else {
                break;
            };
            let Ok(target) = ToolHelpers::delegate_target(&ctx, raw) else {
                break;
            };
            if targets.iter().any(|t| Self::overlap(t, &target)) {
                break;
            }
            targets.push(target);
        }
        targets.len()
    }

    /// True when one folder is the other or inside it.
    pub(super) fn overlap(a: &str, b: &str) -> bool {
        crate::agent::DelegateRules::overlap(a, b)
    }

    /// Puts the ends of a batch in place: results before the first paused call go to
    /// `results`, later ones to `ahead`. Returns the first paused call (its index in
    /// `batch`, the request and the child).
    pub(super) fn sort(
        batch: &[ToolCall],
        ends: Vec<BatchEnd>,
        results: &mut Vec<ContentBlock>,
        ahead: &mut Vec<Ahead>,
    ) -> Option<(usize, Approval, ChildRef)> {
        let mut first = None;
        for (at, end) in ends.into_iter().enumerate() {
            match (end, first.is_some()) {
                (BatchEnd::Done(result), false) => results.push(result),
                (BatchEnd::Done(result), true) => ahead.push(Ahead::Done { result }),
                (BatchEnd::Paused(approval, child), false) => first = Some((at, approval, child)),
                (BatchEnd::Paused(approval, child), true) => ahead.push(Ahead::Waiting {
                    call: batch[at].id.clone(),
                    child: child.id,
                    child_call: child.call_id,
                    approval,
                }),
            }
        }
        first
    }
}

impl AgentRunner<'_> {
    /// Runs `calls` (see [`DelegateBatch`]): the checks before each call in call order,
    /// the children at the same time, then the `post_tool` hooks and the results in call
    /// order. Each child's `delegated` and `delegate_progress` events carry its call id
    /// and thread id.
    pub(super) async fn run_delegates(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        calls: &[ToolCall],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Vec<BatchEnd> {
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
        let ran = {
            let sink = Mutex::new(&mut *on_event);
            let parent: &AgentThread = thread;
            let runs = calls
                .iter()
                .zip(&early)
                .filter(|(_, early)| early.is_none())
                .map(|(call, _)| {
                    let sink = &sink;
                    async move {
                        // Only the notice lines are kept; child progress is display only.
                        let mut notes = Vec::new();
                        let end = {
                            let mut forward = |event: AgentEvent| {
                                if event.is_notice() {
                                    notes.push(event.clone());
                                }
                                (sink.lock().unwrap_or_else(PoisonError::into_inner))(event);
                            };
                            self.delegate(parent, call, None, &mut forward).await
                        };
                        (end, notes)
                    }
                });
            futures_util::future::join_all(runs).await
        };
        let mut ran = ran.into_iter();
        let mut ends = Vec::with_capacity(calls.len());
        for (call, early) in calls.iter().zip(early) {
            if let Some(reason) = early {
                ends.push(BatchEnd::Done(Self::finish_call(
                    call,
                    (reason, true),
                    on_event,
                )));
                continue;
            }
            let Some((end, notes)) = ran.next() else {
                break;
            };
            for event in &notes {
                thread.note(event);
            }
            ends.push(match end {
                DelegateEnd::Paused { child, .. } if thread.cancel_requested() => {
                    BatchEnd::Done(self.cancel_ask(call, Some(child), on_event))
                }
                DelegateEnd::Paused { approval, child } => BatchEnd::Paused(approval, child),
                DelegateEnd::Done {
                    mut content,
                    is_error,
                } => {
                    self.after_call(thread, hooks, call, (&mut content, is_error), on_event)
                        .await;
                    BatchEnd::Done(Self::finish_call(call, (content, is_error), on_event))
                }
            });
        }
        ends
    }
}
