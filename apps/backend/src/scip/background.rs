//! Shared state of a [`super::ScipIndex`] and the background rebuild pass.
//!
//! A pass recomputes the per-indexer keys, runs only the indexers whose key changed, and
//! swaps in a new graph with every index that built. A failed indexer keeps its last good
//! index, records its error, and does not hold back the others; it is tried again only when
//! its key changes again.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;

use super::ScipGraph;
use super::cache::{IndexPlan, IndexStatus};
use super::watch::WatchMsg;

/// One index of the current graph plus its background state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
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
    /// True when the index of `plan` is in the cache, so [`Self::graph`] will not run the
    /// indexer for it.
    fn has_index(&self, plan: &IndexPlan) -> bool;
    /// The merged graph of `plans`, all of them built.
    fn graph(&self, plans: &[IndexPlan]) -> Result<ScipGraph, String>;
}

/// What one pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PassOutcome {
    /// Indexers whose key changed, in plan order.
    pub rebuilt: Vec<String>,
    /// Indexers (of `rebuilt`) that failed; each keeps its last good index.
    pub failed: Vec<String>,
    /// True when a new graph replaced the old one.
    pub published: bool,
}

/// Where one indexer stands. `built` is its index in the cached graph, when it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
enum IndexerState {
    /// The graph holds the index of the current key.
    Fresh { built: IndexStatus },
    /// The sources changed and `want` was not tried yet.
    Stale {
        built: Option<IndexStatus>,
        want: String,
    },
    /// A pass runs the indexer for `key`.
    Rebuilding {
        built: Option<IndexStatus>,
        key: String,
    },
    /// The last try for `key` failed. Not tried again until the key changes.
    Failed {
        built: Option<IndexStatus>,
        key: String,
        error: String,
    },
}

impl IndexerState {
    fn built(&self) -> Option<&IndexStatus> {
        match self {
            Self::Fresh { built } => Some(built),
            Self::Stale { built, .. }
            | Self::Rebuilding { built, .. }
            | Self::Failed { built, .. } => built.as_ref(),
        }
    }

    fn into_built(self) -> Option<IndexStatus> {
        match self {
            Self::Fresh { built } => Some(built),
            Self::Stale { built, .. }
            | Self::Rebuilding { built, .. }
            | Self::Failed { built, .. } => built,
        }
    }

    /// The key of the current sources, as last computed.
    fn want(&self) -> &str {
        match self {
            Self::Fresh { built } => &built.key,
            Self::Stale { want, .. } => want,
            Self::Rebuilding { key, .. } | Self::Failed { key, .. } => key,
        }
    }

    /// True when a build for `key` ran or runs now.
    fn tried(&self, key: &str) -> bool {
        !matches!(self, Self::Stale { .. }) && self.want() == key
    }

    /// The state once the sources have `key`. A rebuild in progress stays: its pass ends
    /// first, and the next pass sees the new key.
    fn with_want(self, key: &str) -> Self {
        if self.tried(key) || matches!(self, Self::Rebuilding { .. }) {
            return self;
        }
        match self.into_built() {
            Some(built) if built.key == key => Self::Fresh { built },
            built => Self::Stale {
                built,
                want: key.to_string(),
            },
        }
    }

    fn live_status(&self, status: IndexStatus) -> LiveIndexStatus {
        LiveIndexStatus {
            stale: self.want() != status.key,
            rebuilding: matches!(self, Self::Rebuilding { .. }),
            last_error: match self {
                Self::Failed { error, .. } => Some(error.clone()),
                _ => None,
            },
            status,
        }
    }
}

type IndexerStates = BTreeMap<String, IndexerState>;

#[derive(Default)]
pub(crate) struct IndexShared {
    /// Last good graph. Locked only to read or swap it.
    cached: Mutex<Option<Arc<ScipGraph>>>,
    /// Counts the swaps of `cached`. Raised after the swap, so a reader never pairs a new
    /// generation with the old graph.
    generation: AtomicU64,
    /// Held for a whole build, so one build runs at a time.
    build: Mutex<()>,
    /// One state per indexer label.
    live: Mutex<IndexerStates>,
    /// Wakes the watcher; `Some` while a watcher runs.
    nudge: Mutex<Option<Sender<WatchMsg>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl IndexShared {
    pub(crate) fn build_guard(&self) -> MutexGuard<'_, ()> {
        lock(&self.build)
    }

    pub(crate) fn cached(&self) -> Option<Arc<ScipGraph>> {
        lock(&self.cached).clone()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Swaps in a new last good graph.
    pub(crate) fn install(&self, graph: Arc<ScipGraph>) {
        *lock(&self.cached) = Some(graph);
        self.generation.fetch_add(1, Ordering::SeqCst);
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
        let mut live = lock(&self.live);
        Self::note_wants(&mut live, plans);
        !Self::untried(&live, plans).is_empty() || Self::removed(&live, plans)
    }

    fn note_wants(live: &mut IndexerStates, plans: &[IndexPlan]) {
        for plan in plans {
            let state = live.remove(&plan.label).map_or_else(
                || IndexerState::Stale {
                    built: None,
                    want: plan.key.clone(),
                },
                |state| state.with_want(&plan.key),
            );
            live.insert(plan.label.clone(), state);
        }
    }

    fn untried(live: &IndexerStates, plans: &[IndexPlan]) -> Vec<String> {
        plans
            .iter()
            .filter(|p| !live.get(&p.label).is_some_and(|s| s.tried(&p.key)))
            .map(|p| p.label.clone())
            .collect()
    }

    fn removed(live: &IndexerStates, plans: &[IndexPlan]) -> bool {
        live.keys()
            .any(|label| !plans.iter().any(|p| &p.label == label))
    }

    /// Stores a graph built by a synchronous load. An indexer missing from it failed; the
    /// graph's warnings say why.
    pub(crate) fn store(&self, plans: &[IndexPlan], graph: Arc<ScipGraph>) {
        *lock(&self.live) = plans
            .iter()
            .map(|plan| {
                let built = graph.index.iter().find(|s| s.indexer == plan.label);
                let state = built.map_or_else(
                    || IndexerState::Failed {
                        built: None,
                        key: plan.key.clone(),
                        error: graph.warnings.join("; "),
                    },
                    |built| IndexerState::Fresh {
                        built: built.clone(),
                    },
                );
                (plan.label.clone(), state)
            })
            .collect();
        self.install(graph);
    }

    /// One background pass: rebuilds only the indexers whose key changed since the last try.
    pub(crate) fn pass(&self, runner: &dyn IndexRunner) -> PassOutcome {
        let _build = self.build_guard();
        let plans = runner.plan();
        let Some(changed) = self.begin_pass(&plans) else {
            return PassOutcome::default();
        };
        let (built, failed) = Self::build_changed(runner, &plans, &changed);
        self.record_failures(&failed);
        // With only failures nothing is new, so the last good graph stays as it is.
        let published =
            (!built.is_empty() || failed.is_empty()) && self.publish(runner, &plans, built);
        PassOutcome {
            rebuilt: changed,
            failed: failed.into_iter().map(|(label, _)| label).collect(),
            published,
        }
    }

    /// Marks the changed indexers as rebuilding. `None` when no key changed and no indexer
    /// went away.
    fn begin_pass(&self, plans: &[IndexPlan]) -> Option<Vec<String>> {
        let mut live = lock(&self.live);
        Self::note_wants(&mut live, plans);
        let changed = Self::untried(&live, plans);
        if changed.is_empty() && !Self::removed(&live, plans) {
            return None;
        }
        live.retain(|label, _| plans.iter().any(|p| &p.label == label));
        for plan in plans.iter().filter(|p| changed.contains(&p.label)) {
            let built = live.remove(&plan.label).and_then(IndexerState::into_built);
            let key = plan.key.clone();
            live.insert(plan.label.clone(), IndexerState::Rebuilding { built, key });
        }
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

    fn record_failures(&self, failed: &[(String, String)]) {
        let mut live = lock(&self.live);
        for (label, err) in failed {
            tracing::warn!("background index rebuild failed: {err}");
            Self::mark_failed(&mut live, label, err);
        }
    }

    fn mark_failed(live: &mut IndexerStates, label: &str, error: &str) {
        if let Some(state) = live.remove(label) {
            let key = state.want().to_string();
            let failed = IndexerState::Failed {
                built: state.into_built(),
                key,
                error: error.to_string(),
            };
            live.insert(label.to_string(), failed);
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
        match runner.graph(&self.publishable(runner, plans)) {
            Ok(mut graph) => {
                for status in &mut graph.index {
                    if let Some(fresh) = built.iter().find(|b| b.indexer == status.indexer) {
                        status.clone_from(fresh);
                    }
                }
                self.adopt(&graph);
                self.install(Arc::new(graph));
                true
            }
            Err(err) => {
                tracing::warn!("background index merge failed: {err}");
                let mut live = lock(&self.live);
                for status in built {
                    Self::mark_failed(&mut live, &status.indexer, &err);
                }
                false
            }
        }
    }

    /// The plans of the next graph. A failed indexer stays at the key of its last good
    /// index, and is left out when it has none in the cache; it is never run here.
    fn publishable(&self, runner: &dyn IndexRunner, plans: &[IndexPlan]) -> Vec<IndexPlan> {
        let live = lock(&self.live);
        plans
            .iter()
            .filter_map(|plan| match live.get(&plan.label) {
                Some(IndexerState::Failed { built, .. }) => {
                    let last_good = IndexPlan {
                        key: built.as_ref()?.key.clone(),
                        ..plan.clone()
                    };
                    runner.has_index(&last_good).then_some(last_good)
                }
                _ => Some(plan.clone()),
            })
            .collect()
    }

    /// Takes each indexer's index from the new graph. A failed indexer stays failed; a
    /// built one missing from the graph could not be read back.
    fn adopt(&self, graph: &ScipGraph) {
        let mut live = lock(&self.live);
        for (label, state) in live.iter_mut() {
            let built = graph.index.iter().find(|s| &s.indexer == label).cloned();
            let next = match (&*state, built) {
                (IndexerState::Failed { key, error, .. }, built) => IndexerState::Failed {
                    built,
                    key: key.clone(),
                    error: error.clone(),
                },
                (_, Some(built)) => IndexerState::Fresh { built },
                (other, None) => IndexerState::Failed {
                    built: None,
                    key: other.want().to_string(),
                    error: graph.warnings.join("; "),
                },
            };
            *state = next;
        }
    }

    /// One entry per indexer: those with an index first, then those never built.
    pub(crate) fn status(&self) -> Vec<LiveIndexStatus> {
        let live = lock(&self.live);
        let built = live
            .values()
            .filter_map(|state| state.built().map(|b| state.live_status(b.clone())));
        let never_built = live
            .iter()
            .filter(|(_, state)| state.built().is_none())
            .map(|(label, state)| LiveIndexStatus {
                stale: true,
                ..state.live_status(IndexStatus {
                    indexer: label.clone(),
                    key: state.want().to_string(),
                    built_ms: 0,
                    from_cache: false,
                })
            });
        built.chain(never_built).collect()
    }

    pub(crate) fn annotate(&self, statuses: Vec<IndexStatus>) -> Vec<LiveIndexStatus> {
        let live = lock(&self.live);
        statuses
            .into_iter()
            .map(|status| match live.get(&status.indexer) {
                Some(state) => state.live_status(status),
                None => LiveIndexStatus {
                    status,
                    stale: false,
                    rebuilding: false,
                    last_error: None,
                },
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::scip::cache::IndexerKind;

    /// Indexer runner with set keys and failures that records which indexers ran.
    #[derive(Clone, Default)]
    pub(crate) struct FakeRunner {
        pub plans: Arc<Mutex<Vec<IndexPlan>>>,
        pub failing: Arc<Mutex<BTreeSet<String>>>,
        pub builds: Arc<Mutex<Vec<String>>>,
        /// Indexers whose cached index was deleted.
        pub index_gone: Arc<Mutex<BTreeSet<String>>>,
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

        fn has_index(&self, plan: &IndexPlan) -> bool {
            !self.index_gone.lock().unwrap().contains(&plan.label)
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
    fn each_published_graph_raises_the_generation() {
        let shared = IndexShared::default();
        let runner = FakeRunner::with(&[("rust", "r1")]);
        assert_eq!(shared.generation(), 0);
        assert!(shared.pass(&runner).published);
        assert_eq!(shared.generation(), 1);
        assert_eq!(shared.pass(&runner), PassOutcome::default(), "no change");
        assert_eq!(shared.generation(), 1);
        runner.set_keys(&[("rust", "r2")]);
        assert!(shared.pass(&runner).published);
        assert_eq!(shared.generation(), 2);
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
    fn a_failed_indexer_does_not_block_the_others() {
        let shared = IndexShared::default();
        let runner = FakeRunner::with(&[("rust", "r1"), ("ts web", "t1")]);
        shared.pass(&runner);

        runner.set_keys(&[("rust", "r2"), ("ts web", "t2")]);
        runner.failing.lock().unwrap().insert("rust".to_string());
        let outcome = shared.pass(&runner);
        assert_eq!(outcome.failed, ["rust"]);
        assert!(outcome.published, "the built index is published");

        let status = shared.status();
        assert_eq!(status[0].status.key, "r1", "rust keeps its last good index");
        assert!(status[0].stale);
        assert!(!status[0].rebuilding);
        assert_eq!(
            status[0].last_error.as_deref(),
            Some("rust: indexer crashed")
        );
        assert_eq!(status[1].status.key, "t2", "ts web is live");
        assert!(!status[1].stale);
        assert_eq!(status[1].last_error, None);
        assert_eq!(status[1].status.built_ms, 7, "timing of the indexer run");

        runner.take_builds();
        runner.set_keys(&[("rust", "r2"), ("ts web", "t3")]);
        let outcome = shared.pass(&runner);
        assert_eq!(outcome.rebuilt, ["ts web"]);
        assert!(outcome.published);
        assert_eq!(runner.take_builds(), ["ts web"], "rust is not tried again");
        let status = shared.status();
        assert_eq!(status[0].status.key, "r1", "still the last good index");
        assert!(status[0].last_error.is_some(), "the failure stays visible");
        assert_eq!(status[1].status.key, "t3");
    }

    #[test]
    fn a_never_built_failed_indexer_does_not_block_the_others() {
        let shared = IndexShared::default();
        let runner = FakeRunner::with(&[("rust", "r1"), ("ts web", "t1")]);
        runner.failing.lock().unwrap().insert("rust".to_string());
        assert!(shared.pass(&runner).published);

        let graph = shared.cached().unwrap();
        let indexers: Vec<&str> = graph.index.iter().map(|s| s.indexer.as_str()).collect();
        assert_eq!(indexers, ["ts web"], "no index for rust yet");
        let status = shared.status();
        assert_eq!(status[0].status.key, "t1");
        assert!(!status[0].stale);
        assert_eq!(status[1].status.indexer, "rust", "never built comes last");
        assert!(status[1].stale);
        assert!(status[1].last_error.is_some());
    }

    #[test]
    fn a_failed_indexer_whose_old_index_is_gone_is_left_out() {
        let shared = IndexShared::default();
        let runner = FakeRunner::with(&[("rust", "r1"), ("ts web", "t1")]);
        shared.pass(&runner);

        runner.set_keys(&[("rust", "r2"), ("ts web", "t2")]);
        runner.failing.lock().unwrap().insert("rust".to_string());
        runner.index_gone.lock().unwrap().insert("rust".to_string());
        assert!(shared.pass(&runner).published);

        let status = shared.status();
        assert_eq!(status[0].status.indexer, "ts web");
        assert_eq!(status[1].status.indexer, "rust");
        assert_eq!(status[1].status.key, "r2", "the graph has no rust index");
        assert!(status[1].stale && status[1].last_error.is_some());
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
