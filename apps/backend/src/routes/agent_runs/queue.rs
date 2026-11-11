//! The message queue of an agent thread on this server (#781): `GET`, `POST` and
//! `DELETE /api/agent/threads/{id}/queued[/{item}]`, `POST …/queued/send`, and the step at
//! the end of a run that starts the next queued message.
//!
//! The thread's run lock decides: a message for a thread with no run and nothing queued
//! starts a run at once; otherwise it waits in the queue. A run that ends done or at the
//! step limit hands its lock to a run of the first queued message. Nothing drains at
//! start-up: after a restart a queue waits until the user acts.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::OwnedMutexGuard;

use super::AgentRunStarted;
use crate::agent::{
    LeadWake, NewQueued, QueueOutcome, QueuedFrom, QueuedMessage, ThreadHeader, ThreadQueue,
    ThreadStore,
};
use crate::error::BackendError;
use crate::routes::agent::AgentInput;
use crate::routes::{RouteHelpers, SharedState};

/// `POST /api/agent/threads/{id}/queued`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentQueueBody {
    pub text: String,
    /// `cli` for `connor thread prompt --queue`; default `user`.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub from: Option<QueueSender>,
}

/// Who queues over HTTP; only a lead's `prompt_thread` queues as `lead`.
#[derive(Clone, Copy, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum QueueSender {
    User,
    Cli,
}

/// The reply of `POST` and `DELETE …/queued`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentQueueReply {
    /// The message started a run at once (the thread had no run and nothing queued):
    /// follow it on `GET …/events`.
    pub started: bool,
    /// The thread's queue now, oldest first.
    pub queued: Vec<QueuedMessage>,
}

impl RouteHelpers {
    pub(in crate::routes) async fn list_agent_queue(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<Vec<QueuedMessage>>, BackendError> {
        let store = ThreadStore::new(&Self::canonical_root(&state)?);
        Ok(Json(ThreadQueue::open(&store).items(&id)?))
    }

    pub(in crate::routes) async fn queue_agent_message(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentQueueBody>,
    ) -> Result<Json<AgentQueueReply>, BackendError> {
        let from = match body.from {
            Some(QueueSender::Cli) => QueuedFrom::Cli,
            Some(QueueSender::User) | None => QueuedFrom::User,
        };
        let outcome = Self::enqueue(&state, &id, NewQueued::new(body.text, from)).await?;
        let store = ThreadStore::new(&Self::canonical_root(&state)?);
        Ok(Json(AgentQueueReply {
            started: outcome == QueueOutcome::Started,
            queued: ThreadQueue::open(&store).items(&id)?,
        }))
    }

    pub(in crate::routes) async fn drop_queued_message(
        State(state): State<Arc<SharedState>>,
        AxumPath((id, item)): AxumPath<(String, u64)>,
    ) -> Result<Json<AgentQueueReply>, BackendError> {
        let store = ThreadStore::new(&Self::canonical_root(&state)?);
        let queue = ThreadQueue::open(&store);
        if queue.remove(&id, item)?.is_none() {
            return Err(BackendError::NotFound {
                item: format!("queued message {item} of thread {id}"),
            });
        }
        Ok(Json(AgentQueueReply {
            started: false,
            queued: queue.items(&id)?,
        }))
    }

    /// `POST …/queued/send`: the user starts the first queued message now (a queue kept
    /// after a restart, an error or a cancel). Refused during a run and while the thread
    /// waits for an approval.
    pub(in crate::routes) async fn send_agent_queue(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<(StatusCode, Json<AgentRunStarted>), BackendError> {
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        Self::refuse_pending(&store, &id)?;
        let lock = state.agent_lock(&id).await;
        let Ok(guard) = lock.try_lock_owned() else {
            return Err(Self::run_in_progress(&id));
        };
        let Some(item) = ThreadQueue::open(&store).take_first(&id)? else {
            return Err(BackendError::Conflict {
                reason: format!("thread `{id}` has no queued message"),
            });
        };
        let launched = Self::start_queued(&state, &store, &id, &item, guard);
        let launched = match launched {
            Ok(launched) => launched,
            Err(err) => {
                let _ = ThreadQueue::open(&store).put_back(&id, item);
                return Err(err);
            }
        };
        Ok((
            StatusCode::ACCEPTED,
            Json(AgentRunStarted {
                running: true,
                thread: launched,
            }),
        ))
    }

    /// Queues `new` on thread `id`, or starts it at once when the thread has no run, no
    /// queued message and no request waiting for the user.
    pub(in crate::routes) async fn enqueue(
        state: &Arc<SharedState>,
        id: &str,
        new: NewQueued,
    ) -> Result<QueueOutcome, BackendError> {
        let root = Self::canonical_root(state)?;
        let store = ThreadStore::new(&root);
        let (_, thread, _) = store.load(id)?;
        let waits = thread.pending.is_some();
        let lock = state.agent_lock(id).await;
        let queue = ThreadQueue::open(&store);
        // Checked and changed while the queue is held: a run that ends now either sees
        // this message or has released its lock before this check.
        if let Ok(guard) = lock.try_lock_owned()
            && !waits
            && queue.items(id)?.is_empty()
        {
            drop(queue);
            let item = QueuedMessage {
                id: 0,
                text: new.text,
                from: new.from,
                lead: new.lead,
                call: new.call,
                queued_ms: 0,
            };
            Self::start_queued(state, &store, id, &item, guard)?;
            return Ok(QueueOutcome::Started);
        }
        queue.push(id, new)?;
        Ok(QueueOutcome::Queued {
            position: queue.items(id)?.len(),
        })
    }

    /// The end of a run on this server: a run that `drains` hands its lock to a run of the
    /// first queued message; otherwise (or with nothing queued) the lock is released.
    pub(super) fn next_queued(
        state: &Arc<SharedState>,
        id: &str,
        drains: bool,
        guard: OwnedMutexGuard<()>,
    ) {
        let Ok(root) = Self::canonical_root(state) else {
            return;
        };
        let store = ThreadStore::new(&root);
        let queue = ThreadQueue::open(&store);
        let next = if drains {
            queue.take_first(id).unwrap_or_else(|err| {
                tracing::warn!("cannot read the queue of thread {id}: {err}");
                None
            })
        } else {
            None
        };
        // A wake note (#780) waits for the user once the children's cost cap is reached.
        let next = match next {
            Some(item) if !Self::wake_within_cap(state, id, item.from) => {
                if let Err(err) = queue.put_back(id, item) {
                    tracing::warn!("cannot keep the wake note of thread {id}: {err}");
                }
                None
            }
            next => next,
        };
        let Some(item) = next else {
            // Released while the queue is held, so a message queued now starts at once.
            drop(guard);
            return;
        };
        drop(queue);
        if let Err(err) = Self::start_queued(state, &store, id, &item, guard) {
            tracing::warn!("the queued message of thread {id} did not start: {err}");
            if let Err(err) = ThreadQueue::open(&store).put_back(id, item) {
                tracing::warn!("cannot keep the queued message of thread {id}: {err}");
            }
        }
    }

    /// Starts a run of `item` with the thread's run lock. A lead's message first records
    /// its call as the child's `prompted_by_call`, so a replayed call is seen.
    pub(super) fn start_queued(
        state: &Arc<SharedState>,
        store: &ThreadStore,
        id: &str,
        item: &QueuedMessage,
        guard: OwnedMutexGuard<()>,
    ) -> Result<crate::routes::agent::AgentThreadView, BackendError> {
        if let Some(call) = &item.call {
            let header = store.header(id)?;
            store.set_header(&ThreadHeader {
                prompted_by_call: Some(call.clone()),
                ..header
            })?;
        }
        let input = AgentInput::Message {
            text: item.text.clone(),
            images: Vec::new(),
        };
        Ok(Self::launch_run(state, id, input, guard)?.thread)
    }

    /// False for a wake item of a lead whose children spent the cost cap.
    fn wake_within_cap(state: &SharedState, id: &str, from: QueuedFrom) -> bool {
        from != QueuedFrom::Wake
            || Self::thread_rows(state).is_ok_and(|rows| LeadWake::within_cap(&rows, id))
    }

    fn refuse_pending(store: &ThreadStore, id: &str) -> Result<(), BackendError> {
        let (_, thread, _) = store.load(id)?;
        if thread.pending.is_some() {
            return Err(BackendError::Conflict {
                reason: format!(
                    "thread `{id}` waits for an approval; answer it first, then the queue goes on when the run ends done"
                ),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;
