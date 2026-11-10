//! `connor serve` hosts a lead thread's children (#657): each child is a saved thread
//! with its own worktree, run in the background like any run started on this server
//! (`launch_run`), so it outlives the lead's tool call. Its approvals take the normal
//! paths (attention state, notifications, Fleet); this host cannot answer them.
//!
//! When the server starts, a lead whose run stopped inside `wait_threads` waits again
//! on the same threads for the time left ([`ServeThreads::resume_parked`]).

use std::sync::Arc;

use tokio::sync::watch;

use super::agent::{AgentInput, RequestedModel};
use super::{RouteHelpers, SharedState};
use crate::agent::{
    AgentRunner, HostFuture, SpawnedThread, ThreadHost, ThreadOrigin, ThreadSpawn, ThreadStore,
    ThreadSummary,
};
use crate::error::BackendError;

/// The [`ThreadHost`] of runs on this server.
pub(super) struct ServeThreads {
    state: Arc<SharedState>,
}

impl ServeThreads {
    pub(super) fn new(state: Arc<SharedState>) -> Self {
        Self { state }
    }

    async fn start(&self, spawn: ThreadSpawn) -> Result<SpawnedThread, BackendError> {
        let ThreadSpawn {
            mut header,
            model,
            thread,
            prompt,
            from_branch,
        } = spawn;
        if let Some(model) = model {
            // Unset fields keep the lead's; the managed locks and the key are checked.
            let requested = RequestedModel {
                provider: model.provider,
                model: model.model,
            };
            let choice = RouteHelpers::choose_model(&self.state, requested, Some(&header))?;
            header.provider = choice.account().label();
            header.model = choice.model;
        }
        let root = RouteHelpers::canonical_root(&self.state)?;
        header.worktree =
            RouteHelpers::new_worktree(&root, &header.id, from_branch.as_deref()).await?;
        ThreadStore::new(&root).create(&header, &thread)?;
        let guard = self.state.agent_lock(&header.id).await.lock_owned().await;
        let input = AgentInput::Message {
            text: prompt,
            images: Vec::new(),
        };
        // The run goes on in the background; its result is not awaited.
        let _run = RouteHelpers::launch_run(&self.state, &header.id, input, guard)?;
        Ok(SpawnedThread {
            model: format!("{}/{}", header.provider, header.model),
            id: header.id,
            branch: header.worktree.map(|wt| wt.branch),
        })
    }

    async fn follow_up(&self, id: &str, call: &str, prompt: String) -> Result<(), BackendError> {
        let lock = self.state.agent_lock(id).await;
        // A run that started since the lead looked (the user, another call) keeps it.
        let Ok(guard) = lock.try_lock_owned() else {
            return Err(RouteHelpers::run_in_progress(id));
        };
        // Saved before the run starts, so a replay of the call is seen.
        let store = ThreadStore::new(&RouteHelpers::canonical_root(&self.state)?);
        let header = store.header(id)?;
        store.set_header(&crate::agent::ThreadHeader {
            prompted_by_call: Some(call.to_string()),
            ..header
        })?;
        let input = AgentInput::Message {
            text: prompt,
            images: Vec::new(),
        };
        let _run = RouteHelpers::launch_run(&self.state, id, input, guard)?;
        Ok(())
    }
}

impl ServeThreads {
    /// At server start: each lead whose run stopped inside `wait_threads` (a saved wait
    /// with no result) runs again to wait on the same threads for the time left, then
    /// goes on. Nothing else resumes; no call of that step runs again.
    pub(super) fn resume_parked(state: &Arc<SharedState>) {
        let Ok(root) = RouteHelpers::canonical_root(state) else {
            return;
        };
        let store = ThreadStore::new(&root);
        let Ok(headers) = store.list() else {
            return;
        };
        let leads = headers
            .into_iter()
            .filter(|h| h.orchestrate && h.origin == ThreadOrigin::Root && !h.archived)
            .filter(|h| {
                store
                    .load(&h.id)
                    .is_ok_and(|(_, thread, _)| AgentRunner::parked_wait_of(&thread).is_some())
            });
        for header in leads {
            let state = Arc::clone(state);
            tokio::spawn(async move {
                let guard = state.agent_lock(&header.id).await.lock_owned().await;
                let id = &header.id;
                match RouteHelpers::launch_run(&state, id, AgentInput::ResumeWait, guard) {
                    Ok(_run) => tracing::info!("lead thread {id}: waiting on its threads again"),
                    Err(err) => tracing::warn!("lead thread {id}: cannot resume its wait: {err}"),
                }
            });
        }
    }
}

impl ThreadHost for ServeThreads {
    fn spawn(&self, spawn: ThreadSpawn) -> HostFuture<'_, Result<SpawnedThread, String>> {
        Box::pin(async move { self.start(spawn).await.map_err(|err| err.to_string()) })
    }

    fn prompt(&self, id: &str, call: &str, prompt: String) -> HostFuture<'_, Result<(), String>> {
        let id = id.to_string();
        let call = call.to_string();
        Box::pin(async move {
            self.follow_up(&id, &call, prompt)
                .await
                .map_err(|err| err.to_string())
        })
    }

    fn rows(&self) -> Result<Vec<ThreadSummary>, String> {
        RouteHelpers::thread_rows(&self.state).map_err(|err| err.to_string())
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.state.agent_runs.attention_changes()
    }
}
