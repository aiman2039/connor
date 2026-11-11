//! Wake on child done on this server (#780): `POST /api/agent/threads/{id}/wake` sets a
//! lead's switch (only the user), and the end of a child's run here adds its note to the
//! lead's queue and, after `LeadWake::SETTLE`, starts the lead's wake run when nothing
//! waits for the user (`LeadWake::ready`). A lead that runs takes the note when its run
//! ends done. Nothing fires at start-up: a note kept over a restart waits for the user.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Deserialize;

use crate::agent::{ChildEnd, LeadWake, ThreadHeader, ThreadQueue, ThreadStore};
use crate::error::BackendError;
use crate::routes::{RouteHelpers, SharedState};

/// `POST /api/agent/threads/{id}/wake`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentWakeBody {
    /// Wake on child done on (`true`) or off.
    pub on: bool,
}

impl RouteHelpers {
    /// Turns wake on child done of the lead `id` on or off; refused for a thread that is
    /// not a lead. Allowed during a run of the lead.
    pub(in crate::routes) async fn set_agent_wake(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentWakeBody>,
    ) -> Result<Json<ThreadHeader>, BackendError> {
        let store = ThreadStore::new(&Self::canonical_root(&state)?);
        let header = LeadWake::set(&store, &id, body.on)?;
        state.agent_runs.touch();
        if body.on {
            // A note that already waits starts now when nothing else waits for the user.
            Self::try_wake(&state, &id).await;
        }
        Ok(Json(header))
    }

    /// The end of a run of thread `id` on this server: a spawned child of a lead with
    /// wake on child done adds its note to the lead's queue, and the lead wakes after
    /// `LeadWake::SETTLE` (children that end in that time join the same run).
    pub(super) fn wake_lead(state: &Arc<SharedState>, id: &str, end: Option<ChildEnd>) {
        let Some(end) = end else {
            return;
        };
        let Ok(root) = Self::canonical_root(state) else {
            return;
        };
        let lead = match LeadWake::child_ended(&ThreadStore::new(&root), id, &end) {
            Ok(Some(lead)) => lead,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!("cannot add the wake note of thread {id}: {err}");
                return;
            }
        };
        let state = Arc::clone(state);
        tokio::spawn(async move {
            tokio::time::sleep(LeadWake::SETTLE).await;
            Self::try_wake(&state, &lead).await;
        });
    }

    /// Starts the lead's wake item as a run when the lead has no run and
    /// `LeadWake::ready`; else the note waits (a run of the lead takes it when it ends
    /// done, or the user sends it).
    pub(super) async fn try_wake(state: &Arc<SharedState>, lead: &str) {
        let Ok(root) = Self::canonical_root(state) else {
            return;
        };
        let store = ThreadStore::new(&root);
        let lock = state.agent_lock(lead).await;
        let Ok(guard) = lock.try_lock_owned() else {
            return;
        };
        let rows = match Self::thread_rows(state) {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!("no wake of lead {lead}: {err}");
                return;
            }
        };
        match LeadWake::ready(&store, lead, &rows) {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => {
                tracing::warn!("no wake of lead {lead}: {err}");
                return;
            }
        }
        let item = match ThreadQueue::open(&store).take_first(lead) {
            Ok(Some(item)) => item,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!("no wake of lead {lead}: {err}");
                return;
            }
        };
        if let Err(err) = Self::start_queued(state, &store, lead, &item, guard) {
            tracing::warn!("the wake run of lead {lead} did not start: {err}");
            if let Err(err) = ThreadQueue::open(&store).put_back(lead, item) {
                tracing::warn!("cannot keep the wake note of lead {lead}: {err}");
            }
        }
    }
}

#[cfg(test)]
#[path = "wake_tests.rs"]
mod tests;
