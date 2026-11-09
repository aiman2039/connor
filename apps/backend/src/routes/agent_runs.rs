//! The runs in progress on this server: what the cancel route reaches.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::agent::RunCancel;

/// The cancel handle of each thread with a run in progress.
#[derive(Default)]
pub(crate) struct AgentRuns {
    runs: Mutex<BTreeMap<String, RunCancel>>,
}

impl AgentRuns {
    /// Stops the thread's run. `false` when it has none.
    pub(crate) fn cancel(&self, id: &str) -> bool {
        let runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        runs.get(id).map(RunCancel::cancel).is_some()
    }

    fn insert(&self, id: &str, cancel: RunCancel) {
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_string(), cancel);
    }

    fn remove(&self, id: &str) {
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }
}

/// A run listed in [`AgentRuns`] until this value is dropped.
pub(super) struct RunSlot {
    runs: Arc<AgentRuns>,
    id: String,
}

impl RunSlot {
    pub(super) fn new(runs: Arc<AgentRuns>, id: &str, cancel: RunCancel) -> Self {
        runs.insert(id, cancel);
        Self {
            runs,
            id: id.to_string(),
        }
    }
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        self.runs.remove(&self.id);
    }
}
