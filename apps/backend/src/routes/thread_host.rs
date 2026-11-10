//! `connor serve` hosts a lead thread's children (#657): each child is a saved thread
//! with its own worktree, run in the background like any run started on this server
//! (`launch_run`), so it outlives the lead's tool call. Its approvals take the normal
//! paths (attention state, notifications, Fleet); this host cannot answer them.

use std::sync::Arc;

use tokio::sync::watch;

use super::agent::AgentInput;
use super::{RouteHelpers, SharedState};
use crate::agent::{
    HostFuture, SpawnedThread, ThreadHost, ThreadSpawn, ThreadStore, ThreadSummary,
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
            thread,
            prompt,
            from_branch,
        } = spawn;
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
            id: header.id,
            branch: header.worktree.map(|wt| wt.branch),
        })
    }

    async fn follow_up(&self, id: &str, prompt: String) -> Result<(), BackendError> {
        let lock = self.state.agent_lock(id).await;
        // A run that started since the lead looked (the user, another call) keeps it.
        let Ok(guard) = lock.try_lock_owned() else {
            return Err(RouteHelpers::run_in_progress(id));
        };
        let input = AgentInput::Message {
            text: prompt,
            images: Vec::new(),
        };
        let _run = RouteHelpers::launch_run(&self.state, id, input, guard)?;
        Ok(())
    }
}

impl ThreadHost for ServeThreads {
    fn spawn(&self, spawn: ThreadSpawn) -> HostFuture<'_, Result<SpawnedThread, String>> {
        Box::pin(async move { self.start(spawn).await.map_err(|err| err.to_string()) })
    }

    fn prompt(&self, id: &str, prompt: String) -> HostFuture<'_, Result<(), String>> {
        let id = id.to_string();
        Box::pin(async move {
            self.follow_up(&id, prompt)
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
