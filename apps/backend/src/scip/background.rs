//! Shared state of a [`super::ScipIndex`]: the last parsed graph for a source fingerprint.
//!
//! A load recomputes the per-indexer keys of the sources and reuses the cached graph only
//! when its fingerprint matches; otherwise it builds again.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::ScipGraph;

#[derive(Default)]
pub(crate) struct IndexShared {
    /// Last good graph. Locked only to read or swap it.
    cached: Mutex<Option<Arc<ScipGraph>>>,
    /// Held for a whole build, so one build runs at a time.
    build: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl IndexShared {
    pub(crate) fn build_guard(&self) -> MutexGuard<'_, ()> {
        lock(&self.build)
    }

    /// Swaps in a new last good graph.
    pub(crate) fn install(&self, graph: Arc<ScipGraph>) {
        *lock(&self.cached) = Some(graph);
    }

    /// The cached graph when it matches `fingerprint`.
    pub(crate) fn usable(&self, fingerprint: &str) -> Option<Arc<ScipGraph>> {
        let graph = lock(&self.cached).clone()?;
        (graph.fingerprint == fingerprint).then_some(graph)
    }
}
