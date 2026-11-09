//! Loads a saved agent thread for a route: read-only, or with the locks a change needs.

use std::path::PathBuf;

use tokio::sync::OwnedMutexGuard;

use super::{RouteHelpers, SharedState};
use crate::agent::{AgentThread, ThreadHeader, ThreadLock, ThreadStore};
use crate::error::BackendError;

/// A thread opened for a change. The two locks are held as long as this value lives, so
/// keep it bound in the route and use its fields; do not destructure it.
pub(super) struct OpenThread {
    pub(super) root: PathBuf,
    pub(super) store: ThreadStore,
    pub(super) header: ThreadHeader,
    pub(super) thread: AgentThread,
    pub(super) saved: usize,
    _writer: ThreadLock,
    _guard: OwnedMutexGuard<()>,
}

impl RouteHelpers {
    /// The canonical root and the thread `id`, loaded without taking a lock.
    pub(super) fn read_thread(
        state: &SharedState,
        id: &str,
    ) -> Result<(PathBuf, ThreadHeader, AgentThread), BackendError> {
        let root = Self::canonical_root(state)?;
        let (header, thread, _) = ThreadStore::new(&root).load(id)?;
        Ok((root, header, thread))
    }

    /// Takes the thread's run lock and file lock, then loads it. Refused during a run.
    pub(super) async fn open_thread(
        state: &SharedState,
        id: &str,
    ) -> Result<OpenThread, BackendError> {
        if state.agent_runs.is_running(id) {
            return Err(Self::run_in_progress(id));
        }
        let guard = state.agent_lock(id).await.lock_owned().await;
        let root = Self::canonical_root(state)?;
        let store = ThreadStore::new(&root);
        let writer = store.lock(id)?;
        let (header, thread, saved) = store.load(id)?;
        Ok(OpenThread {
            root,
            store,
            header,
            thread,
            saved,
            _writer: writer,
            _guard: guard,
        })
    }
}
