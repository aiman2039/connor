//! `connor serve` hosts a lead thread's children (#657): each child is a saved thread
//! with its own worktree, run in the background like any run started on this server
//! (`launch_run`), so it outlives the lead's tool call. Its approvals take the normal
//! paths (attention state, notifications, Fleet); this host cannot answer them.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Serialize;
use tokio::sync::watch;

use super::agent::{AgentInput, RequestedModel};
use super::{RouteHelpers, SharedState};
use crate::agent::{
    CliStates, HostFuture, NewQueued, QueueOutcome, QueuedFrom, SpawnedThread, ThreadHost,
    ThreadOrigin, ThreadRunStatus, ThreadSpawn, ThreadStore, ThreadSummary,
};
use crate::error::BackendError;

/// `POST /api/agent/threads/{id}/cancel-tree` (#779).
#[derive(Debug, PartialEq, Serialize)]
pub struct AgentCancelTreeResponse {
    /// `false` = the lead has no run in progress.
    pub cancelled: bool,
    /// Working children of the lead whose runs were stopped.
    pub children: usize,
}

impl RouteHelpers {
    /// "Stop lead and children" (#779): stops the lead's run, then the run of each working
    /// child it spawned, each as `POST …/cancel` does. Blocked children keep their requests.
    pub(super) async fn cancel_agent_tree(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AgentCancelTreeResponse>, BackendError> {
        // The lead first, so it starts no child meanwhile.
        let cancelled = state.agent_runs.cancel(&id);
        let children = Self::thread_rows(&state)?
            .iter()
            .filter(|r| {
                !r.header.archived
                    && r.status == ThreadRunStatus::Working
                    && matches!(&r.header.origin, ThreadOrigin::Spawned { parent, .. } if *parent == id)
            })
            .filter(|r| state.agent_runs.cancel(&r.header.id))
            .count();
        Ok(Json(AgentCancelTreeResponse {
            cancelled,
            children,
        }))
    }
}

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
            let lead_cli = CliStates::instance_of(&header.provider).is_some();
            let provider = model
                .provider
                .or_else(|| lead_cli.then(|| header.provider.clone()));
            if let Some(cli) = RouteHelpers::cli_choice(provider.as_deref()) {
                // A CLI instance (#783) runs its own model.
                (header.provider, header.model) = cli?;
            } else {
                let requested = RequestedModel {
                    provider,
                    model: model.model,
                };
                let inherit = (!lead_cli).then_some(&header);
                let choice = RouteHelpers::choose_model(&self.state, requested, inherit)?;
                header.provider = choice.account().label();
                header.model = choice.model;
            }
        }
        let root = RouteHelpers::canonical_root(&self.state)?;
        // A delegated child (#670) works in its caller's checkout; a spawned one gets its own.
        if !matches!(header.origin, ThreadOrigin::Delegated { .. }) {
            header.worktree =
                RouteHelpers::new_worktree(&root, &header.id, from_branch.as_deref()).await?;
        }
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

    fn cancel(&self, id: &str) -> bool {
        self.state.agent_runs.cancel(id)
    }

    fn queue(
        &self,
        id: &str,
        call: &str,
        prompt: String,
    ) -> HostFuture<'_, Result<QueueOutcome, String>> {
        let id = id.to_string();
        let new = NewQueued {
            lead: None,
            call: Some(call.to_string()),
            ..NewQueued::new(prompt, QueuedFrom::Lead)
        };
        Box::pin(async move {
            let lead = ThreadStore::new(
                &RouteHelpers::canonical_root(&self.state).map_err(|err| err.to_string())?,
            )
            .header(&id)
            .map_err(|err| err.to_string())?
            .origin
            .parent()
            .map(str::to_string);
            let new = NewQueued { lead, ..new };
            RouteHelpers::enqueue(&self.state, &id, new)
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
    fn pool(&self) -> Option<&crate::llm::ModelPool> {
        Some(&self.state.models)
    }

    fn runs_cli(&self) -> bool {
        true
    }
}
