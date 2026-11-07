//! Shared state of a [`super::ScipIndex`] and the background rebuild pass.
//!
//! A pass recomputes the per-indexer keys, runs only the indexers whose key changed, and
//! swaps in the new graph when all of them succeed. A failed indexer keeps the last good
//! graph and records its error; it is tried again only when its key changes again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;

use super::ScipGraph;
use super::cache::{IndexPlan, IndexStatus};
use super::watch::WatchMsg;

/// One index of the current graph plus its background state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveIndexStatus {
    #[serde(flatten)]
    pub status: IndexStatus,
    /// The sources changed after this index was built; the graph uses the old index.
    pub stale: bool,
    /// The watcher runs this indexer now.
    pub rebuilding: bool,
    /// Why the last background rebuild of this indexer failed; cleared by a success.
    pub last_error: Option<String>,
}

/// Runs the indexers for a background pass. The server uses the real indexers; tests use
/// a fake.
pub(crate) trait IndexRunner: Send + 'static {
    /// The indexes for the current sources, with their keys.
    fn plan(&self) -> Vec<IndexPlan>;
    /// Runs one indexer (or reads its cache) and reports how.
    fn build(&self, plan: &IndexPlan) -> Result<IndexStatus, String>;
    /// The merged graph of `plans`, all of them built.
    fn graph(&self, plans: &[IndexPlan]) -> Result<ScipGraph, String>;
}

/// What one pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PassOutcome {
    /// Indexers whose key changed, in plan order.
    pub rebuilt: Vec<String>,
    /// Indexers (of `rebuilt`) that failed; the last good graph stays.
    pub failed: Vec<String>,
    /// True when a new graph replaced the old one.
    pub published: bool,
}

#[derive(Default)]
struct LiveState {
    /// Key per indexer of the last build try (sync load or pass), good or failed.
    attempted: BTreeMap<String, String>,
    /// Key per indexer of the current sources, as last computed.
    wanted: BTreeMap<String, String>,
    rebuilding: BTreeSet<String>,
    last_error: BTreeMap<String, String>,
}

#[derive(Default)]
pub(crate) struct IndexShared {
    /// Last good graph. Locked only to read or swap it.
    cached: Mutex<Option<Arc<ScipGraph>>>,
    /// Held for a whole build, so one build runs at a time.
    build: Mutex<()>,
    live: Mutex<LiveState>,
    /// Wakes the watcher; `Some` while a watcher runs.
    nudge: Mutex<Option<Sender<WatchMsg>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn keys(plans: &[IndexPlan]) -> BTreeMap<String, String> {
    plans
        .iter()
        .map(|p| (p.label.clone(), p.key.clone()))
        .collect()
}

impl IndexShared {
    pub(crate) fn build_guard(&self) -> MutexGuard<'_, ()> {
        lock(&self.build)
    }

    pub(crate) fn cached(&self) -> Option<Arc<ScipGraph>> {
        lock(&self.cached).clone()
    }

    pub(crate) fn watching(&self) -> bool {
        lock(&self.nudge).is_some()
    }

    pub(crate) fn set_nudge(&self, sender: Sender<WatchMsg>) {
        *lock(&self.nudge) = Some(sender);
    }

    /// The cached graph when it matches `fingerprint`. With a watcher, also a stale
    /// cached graph: the watcher gets a nudge when the keys are new to it.
    pub(crate) fn usable(&self, plans: &[IndexPlan], fingerprint: &str) -> Option<Arc<ScipGraph>> {
        let graph = self.cached()?;
        if graph.fingerprint == fingerprint {
            return Some(graph);
        }
        let nudge = lock(&self.nudge).clone()?;
        if self.note_wanted(plans) {
            let _ = nudge.send(WatchMsg::Nudge);
        }
        Some(graph)
    }

    /// Records the current keys. True when some key was never tried.
    fn note_wanted(&self, plans: &[IndexPlan]) -> bool {
        let wanted = keys(plans);
        let mut live = lock(&self.live);
        let new = wanted != live.attempted;
        live.wanted = wanted;
        new
    }

    /// Stores a graph built by a synchronous load.
    pub(crate) fn store(&self, plans: &[IndexPlan], graph: Arc<ScipGraph>) {
        let built: Vec<String> = graph.index.iter().map(|s| s.indexer.clone()).collect();
        *lock(&self.cached) = Some(graph);
        let mut live = lock(&self.live);
        live.attempted = keys(plans);
        live.wanted = keys(plans);
        for label in built {
            live.last_error.remove(&label);
        }
    }

    /// One background pass: rebuilds only the indexers whose key changed since the last try.
    pub(crate) fn pass(&self, runner: &dyn IndexRunner) -> PassOutcome {
        let _build = self.build_guard();
        let plans = runner.plan();
        let Some(changed) = self.begin_pass(&plans) else {
            return PassOutcome::default();
        };
        let (built, failed) = Self::build_changed(runner, &plans, &changed);
        self.record_errors(&built, &failed);
        let published = failed.is_empty() && self.publish(runner, &plans, built);
        lock(&self.live).rebuilding.clear();
        PassOutcome {
            rebuilt: changed,
            failed: failed.into_iter().map(|(label, _)| label).collect(),
            published,
        }
    }

    /// Marks the changed indexers as rebuilding and their keys as tried. `None` when no
    /// key changed and no indexer went away.
    fn begin_pass(&self, plans: &[IndexPlan]) -> Option<Vec<String>> {
        let current = keys(plans);
        let mut live = lock(&self.live);
        let changed: Vec<String> = plans
            .iter()
            .filter(|p| live.attempted.get(&p.label) != Some(&p.key))
            .map(|p| p.label.clone())
            .collect();
        let removed = live.attempted.keys().any(|l| !current.contains_key(l));
        live.wanted.clone_from(&current);
        if changed.is_empty() && !removed {
            return None;
        }
        live.attempted = current;
        live.rebuilding = changed.iter().cloned().collect();
        Some(changed)
    }

    fn build_changed(
        runner: &dyn IndexRunner,
        plans: &[IndexPlan],
        changed: &[String],
    ) -> (Vec<IndexStatus>, Vec<(String, String)>) {
        let mut built = Vec::new();
        let mut failed = Vec::new();
        for plan in plans.iter().filter(|p| changed.contains(&p.label)) {
            match runner.build(plan) {
                Ok(status) => built.push(status),
                Err(err) => failed.push((plan.label.clone(), err)),
            }
        }
        (built, failed)
    }

    fn record_errors(&self, built: &[IndexStatus], failed: &[(String, String)]) {
        let mut live = lock(&self.live);
        for status in built {
            live.last_error.remove(&status.indexer);
        }
        for (label, err) in failed {
            tracing::warn!("background index rebuild failed: {err}");
            live.last_error.insert(label.clone(), err.clone());
        }
    }

    /// Builds the merged graph and swaps it in. The rebuilt indexes keep the timing of
    /// their indexer run, not of the cache read that followed.
    fn publish(
        &self,
        runner: &dyn IndexRunner,
        plans: &[IndexPlan],
        built: Vec<IndexStatus>,
    ) -> bool {
        match runner.graph(plans) {
            Ok(mut graph) => {
                for status in &mut graph.index {
                    if let Some(fresh) = built.iter().find(|b| b.indexer == status.indexer) {
                        status.clone_from(fresh);
                    }
                }
                *lock(&self.cached) = Some(Arc::new(graph));
                true
            }
            Err(err) => {
                tracing::warn!("background index merge failed: {err}");
                let mut live = lock(&self.live);
                for status in built {
                    live.last_error.insert(status.indexer, err.clone());
                }
                false
            }
        }
    }

    pub(crate) fn status(&self) -> Vec<LiveIndexStatus> {
        let statuses = self.cached().map(|g| g.index.clone()).unwrap_or_default();
        let mut out = self.annotate(statuses);
        let live = lock(&self.live);
        for (label, key) in &live.wanted {
            if out.iter().any(|s| &s.status.indexer == label) {
                continue;
            }
            out.push(LiveIndexStatus {
                status: IndexStatus {
                    indexer: label.clone(),
                    key: key.clone(),
                    built_ms: 0,
                    from_cache: false,
                },
                stale: true,
                rebuilding: live.rebuilding.contains(label),
                last_error: live.last_error.get(label).cloned(),
            });
        }
        out
    }

    pub(crate) fn annotate(&self, statuses: Vec<IndexStatus>) -> Vec<LiveIndexStatus> {
        let live = lock(&self.live);
        statuses
            .into_iter()
            .map(|status| LiveIndexStatus {
                stale: live
                    .wanted
                    .get(&status.indexer)
                    .is_some_and(|key| key != &status.key),
                rebuilding: live.rebuilding.contains(&status.indexer),
                last_error: live.last_error.get(&status.indexer).cloned(),
                status,
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::scip::cache::IndexerKind;

    /// Indexer runner with set keys and failures that records which indexers ran.
    #[derive(Clone, Default)]
    pub(crate) struct FakeRunner {
        pub plans: Arc<Mutex<Vec<IndexPlan>>>,
        pub failing: Arc<Mutex<BTreeSet<String>>>,
        pub builds: Arc<Mutex<Vec<String>>>,
    }

    pub(crate) fn plan(label: &str, key: &str) -> IndexPlan {
        IndexPlan {
            kind: IndexerKind::Rust,
            label: label.to_string(),
            key: key.to_string(),
            dir_name: label.to_string(),
            prefix: String::new(),
        }
    }

    impl FakeRunner {
        pub(crate) fn with(plans: &[(&str, &str)]) -> Self {
            let runner = Self::default();
            runner.set_keys(plans);
            runner
        }

        pub(crate) fn set_keys(&self, plans: &[(&str, &str)]) {
            *self.plans.lock().unwrap() = plans.iter().map(|(l, k)| plan(l, k)).collect();
        }

        pub(crate) fn take_builds(&self) -> Vec<String> {
            std::mem::take(&mut *self.builds.lock().unwrap())
        }
    }

    impl IndexRunner for FakeRunner {
        fn plan(&self) -> Vec<IndexPlan> {
            self.plans.lock().unwrap().clone()
        }

        fn build(&self, plan: &IndexPlan) -> Result<IndexStatus, String> {
            self.builds.lock().unwrap().push(plan.label.clone());
            if self.failing.lock().unwrap().contains(&plan.label) {
                return Err(format!("{}: indexer crashed", plan.label));
            }
            Ok(IndexStatus {
                indexer: plan.label.clone(),
                key: plan.key.clone(),
                built_ms: 7,
                from_cache: false,
            })
        }

        fn graph(&self, plans: &[IndexPlan]) -> Result<ScipGraph, String> {
            Ok(ScipGraph {
                fingerprint: crate::scip::cache::IndexCacheHelpers::fingerprint(plans),
                index: plans
                    .iter()
                    .map(|p| IndexStatus {
                        indexer: p.label.clone(),
                        key: p.key.clone(),
                        built_ms: 1,
                        from_cache: true,
                    })
                    .collect(),
                ..ScipGraph::default()
            })
        }
    }

    #[test]
    fn a_key_change_rebuilds_only_that_indexer() {
        let shared = IndexShared::default();
        let runner = FakeRunner::with(&[("rust", "r1"), ("ts web", "t1")]);
        assert_eq!(
            shared.pass(&runner).rebuilt,
            ["rust", "ts web"],
            "first pass"
        );
        runner.take_builds();

        assert_eq!(shared.pass(&runner), PassOutcome::default(), "no change");
        assert!(runner.take_builds().is_empty());

        runner.set_keys(&[("rust", "r2"), ("ts web", "t1")]);
        let outcome = shared.pass(&runner);
        assert_eq!(outcome.rebuilt, ["rust"]);
        assert!(outcome.published);
        assert_eq!(runner.take_builds(), ["rust"]);
        let status = shared.status();
        assert_eq!(status[0].status.key, "r2");
        assert_eq!(status[0].status.built_ms, 7, "timing of the indexer run");
        assert!(!status[0].status.from_cache);
        assert!(status[1].status.from_cache, "ts web was not rebuilt");

        runner.set_keys(&[("rust", "r2"), ("ts web", "t2")]);
        assert_eq!(shared.pass(&runner).rebuilt, ["ts web"]);
        assert_eq!(runner.take_builds(), ["ts web"]);

        runner.set_keys(&[("rust", "r2")]);
        let outcome = shared.pass(&runner);
        assert!(
            outcome.rebuilt.is_empty() && outcome.published,
            "a removed indexer"
        );
        assert!(runner.take_builds().is_empty());
        assert_eq!(shared.status().len(), 1);
    }

    #[test]
    fn a_failed_rebuild_keeps_the_last_good_index() {
        let shared = IndexShared::default();
        let runner = FakeRunner::with(&[("rust", "r1")]);
        shared.pass(&runner);
        let good = shared.cached().unwrap();

        runner.set_keys(&[("rust", "r2")]);
        runner.failing.lock().unwrap().insert("rust".to_string());
        let outcome = shared.pass(&runner);
        assert_eq!(outcome.failed, ["rust"]);
        assert!(!outcome.published);
        assert!(
            Arc::ptr_eq(&good, &shared.cached().unwrap()),
            "last good graph"
        );
        let status = &shared.status()[0];
        assert_eq!(status.status.key, "r1");
        assert!(status.stale);
        assert!(!status.rebuilding);
        assert_eq!(status.last_error.as_deref(), Some("rust: indexer crashed"));

        runner.take_builds();
        shared.pass(&runner);
        assert!(
            runner.take_builds().is_empty(),
            "no retry until the key changes"
        );

        runner.failing.lock().unwrap().clear();
        runner.set_keys(&[("rust", "r3")]);
        assert!(shared.pass(&runner).published);
        let status = &shared.status()[0];
        assert_eq!((status.status.key.as_str(), status.stale), ("r3", false));
        assert_eq!(status.last_error, None);
    }

    #[test]
    fn a_stale_graph_is_served_only_with_a_watcher() {
        let shared = IndexShared::default();
        let runner = FakeRunner::with(&[("rust", "r1")]);
        shared.pass(&runner);
        let new = [plan("rust", "r2")];
        let fingerprint = crate::scip::cache::IndexCacheHelpers::fingerprint(&new);
        assert!(
            shared.usable(&new, &fingerprint).is_none(),
            "no watcher: build"
        );

        let (tx, rx) = std::sync::mpsc::channel();
        shared.set_nudge(tx);
        let graph = shared.usable(&new, &fingerprint).unwrap();
        assert_eq!(graph.index[0].key, "r1");
        assert!(matches!(rx.try_recv(), Ok(WatchMsg::Nudge)));
        assert!(shared.status()[0].stale);
        assert!(
            shared.annotate(graph.index.clone())[0].stale,
            "check reports say so too"
        );
    }
}
