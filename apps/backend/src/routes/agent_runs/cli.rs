//! Runs of threads on a CLI instance (`provider` = `cli:<instance>`), through the shared
//! [`CliThreadTurn`]. A permission request of the CLI agent waits inside the run (the
//! agent process cannot be paused and restarted), so it is held here as a live ask: the
//! thread view shows it as `pending`, thread lists show the thread `blocked`, and a
//! decision on `POST …/start` or `…/decision` answers it instead of starting a run.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{OwnedMutexGuard, mpsc, oneshot};

use super::{LiveRun, RunSlot};
use crate::acp::client::{CliEvent, CliThreadTurn};
use crate::agent::{
    AgentError, AgentEvent, AgentThread, Approval, ChildEnd, CliStates, Decision, ProposalHelpers,
    RunEnd, ThreadHeader, ThreadLock, ThreadOrigin, ThreadQueue, ThreadStore, TodoItem,
};
use crate::error::BackendError;
use crate::llm::{LlmError, SystemHost};
use crate::routes::agent::AgentRunResponse;
use crate::routes::cli_delegate::{DELEGATE_WAIT, DelegateServer, ProposedPlan, TurnDelegates};
use crate::routes::thread_host::ServeThreads;
use crate::routes::{RouteHelpers, SharedState};

/// Permission requests of CLI runs that wait for the user, by thread.
#[derive(Default)]
pub(crate) struct CliAsks {
    asks: Mutex<BTreeMap<String, (Approval, oneshot::Sender<Decision>)>>,
}

impl CliAsks {
    /// The request the thread's run waits on.
    pub(crate) fn approval(&self, id: &str) -> Option<Approval> {
        self.lock().get(id).map(|(approval, _)| approval.clone())
    }

    /// Answers the waiting request. `false` when there is none.
    pub(crate) fn answer(&self, id: &str, decision: Decision) -> bool {
        self.lock()
            .remove(id)
            .is_some_and(|(_, reply)| reply.send(decision).is_ok())
    }

    /// Drops the waiting request, which denies it.
    pub(crate) fn drop_ask(&self, id: &str) {
        self.lock().remove(id);
    }

    fn hold(&self, id: &str, approval: Approval, reply: oneshot::Sender<Decision>) {
        self.lock().insert(id.to_string(), (approval, reply));
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, (Approval, oneshot::Sender<Decision>)>> {
        self.asks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What a CLI run owns until it ends.
pub(super) struct CliRunTask {
    pub state: Arc<SharedState>,
    pub text: String,
    pub root: PathBuf,
    pub store: ThreadStore,
    pub header: ThreadHeader,
    pub thread: AgentThread,
    pub saved: usize,
    pub thread_root: PathBuf,
    pub live: Arc<LiveRun>,
    pub slot: RunSlot,
    pub guard: OwnedMutexGuard<()>,
    pub writer: ThreadLock,
    pub done: oneshot::Sender<Result<AgentRunResponse, BackendError>>,
}

impl RouteHelpers {
    /// `true` for a thread that runs on a CLI instance.
    pub(super) fn is_cli_thread(header: &ThreadHeader) -> bool {
        CliStates::instance_of(&header.provider).is_some()
    }

    /// The run of one message on a CLI thread: events go to the run's followers, asks
    /// wait in [`CliAsks`], and the thread is saved before the locks go.
    pub(super) async fn cli_run_task(task: CliRunTask) {
        let CliRunTask {
            state,
            text,
            root,
            store,
            header,
            mut thread,
            saved,
            thread_root,
            live,
            slot,
            guard,
            writer,
            done,
        } = task;
        // A restart cut `delegate` calls of the last turn short: the agent hears it first.
        if let Some(note) = TurnDelegates::interrupted_note(&root, &header.id) {
            thread.handoff_seed = Some(match thread.handoff_seed.take() {
                Some(seed) => format!("{seed}\n\n{note}"),
                None => note,
            });
        }
        let proposed: Arc<Mutex<Option<ProposedPlan>>> = Arc::default();
        let listed: Arc<Mutex<Option<Vec<TodoItem>>>> = Arc::default();
        let delegates = TurnDelegates {
            host: Arc::new(ServeThreads::new(Arc::clone(&state))),
            main_root: root.clone(),
            thread_root: thread_root.clone(),
            parent_id: header.id.clone(),
            parent_scope: thread.scope.clone(),
            cancel: live.cancel.clone(),
            wait_limit: DELEGATE_WAIT,
            calls: Mutex::default(),
            ended: tokio::sync::Notify::new(),
            lead: header.origin == ThreadOrigin::Root && header.orchestrate,
            proposal: Arc::clone(&proposed),
            todos: Arc::clone(&listed),
        };
        let server = match DelegateServer::start(delegates).await {
            Ok(server) => Some(server),
            Err(err) => {
                tracing::warn!("no delegate MCP server for {}: {err}", header.id);
                None
            }
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let turn = CliThreadTurn {
            workspace_root: &root,
            thread_root: &thread_root,
            header: &header,
            thread: &mut thread,
            text: &text,
            cancel: Some(&live.cancel),
            host: &SystemHost,
            mcp: server.as_ref().map(|s| &s.mcp),
        }
        .run(tx);
        let follow = Self::follow_cli(&state, &header.id, &live, rx);
        let (end, ()) = tokio::join!(turn, follow);
        drop(server);
        // The turn's `propose_plan` call (#844): saved with the thread, shown at once.
        let proposed = proposed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(ProposedPlan(proposal)) = proposed {
            let proposal = ProposalHelpers::keep_positions(proposal, thread.proposal.as_ref());
            thread.proposal.clone_from(&proposal);
            live.push(AgentEvent::Proposal { proposal });
        }
        // The turn's `todo` calls: the last list is the thread's checklist.
        let listed = listed.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(items) = listed {
            thread.todos.clone_from(&items);
            live.push(AgentEvent::Todo { items });
        }
        state.agent_runs.cli_asks.drop_ask(&header.id);
        let result = end
            .map(|end| {
                if end.cancelled {
                    RunEnd::Cancelled
                } else {
                    RunEnd::Done(end.stop)
                }
            })
            .map_err(|err| {
                AgentError::Llm(LlmError::Transport {
                    url: header.provider.clone(),
                    reason: err.to_string(),
                })
            });
        let saved = store
            .save(&mut thread, saved)
            .map(|_| ())
            .map_err(BackendError::from);
        let drains = matches!(&result, Ok(end) if ThreadQueue::drains_after(end));
        let ended = ChildEnd::of(&result);
        let response = Self::run_response(&root, &header, &thread, result, saved, &live);
        drop(slot);
        drop(writer);
        // The first queued message starts now with this lock, or the lock is released (#781).
        Self::next_queued(&state, &header.id, drains, guard);
        // A lead's child that ended wakes the lead when the user turned that on (#780).
        Self::wake_lead(&state, &header.id, ended);
        let _ = done.send(response);
    }

    /// Passes the turn's events on until the turn drops its sender.
    async fn follow_cli(
        state: &SharedState,
        id: &str,
        live: &LiveRun,
        mut rx: mpsc::UnboundedReceiver<CliEvent>,
    ) {
        while let Some(event) = rx.recv().await {
            match event {
                CliEvent::Agent(event) => live.push(event),
                CliEvent::Ask { ask, reply } => {
                    let approval = ask.approval();
                    state.agent_runs.cli_asks.hold(id, approval.clone(), reply);
                    live.push(AgentEvent::PermissionRequest {
                        tool_call_id: ask.tool_call_id,
                        approval,
                        child_thread: None,
                    });
                    state.agent_runs.touch();
                }
                CliEvent::State(_) => state.agent_runs.touch(),
            }
        }
    }
}
