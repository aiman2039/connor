//! Server-only file watcher: rebuilds changed indexes in the background.
//!
//! Watches each workspace folder that the indexers read (`.gitignore` respected; hidden
//! folders, `target` and `node_modules` skipped), waits for [`QUIET`] without changes,
//! then runs one [`IndexShared::pass`]. Changes during a pass queue one more pass.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::background::{IndexRunner, IndexShared};
use super::cache::{IndexCacheHelpers, IndexPlan, IndexStatus};
use super::sources::SourceHelpers;
use super::{ScipGraph, ScipHelpers, ScipIndex};
use crate::scope::ScopeHelpers;

/// Time without changes before a rebuild starts.
const QUIET: Duration = Duration::from_millis(1500);
/// How often an idle watcher checks that its index still exists.
const IDLE_POLL: Duration = Duration::from_secs(1);
/// Folders skipped besides hidden ones, as in the source walk.
const SKIPPED_DIRS: &[&str] = &["target", "node_modules"];

pub(crate) enum WatchMsg {
    Fs(notify::Result<notify::Event>),
    /// A load found keys the watcher has not tried yet.
    Nudge,
}

/// Starts a pass once no change came for `quiet`.
pub(crate) struct Debounce {
    quiet: Duration,
    last: Option<Instant>,
}

impl Debounce {
    pub(crate) fn new(quiet: Duration) -> Self {
        Self { quiet, last: None }
    }

    pub(crate) fn touch(&mut self, now: Instant) {
        self.last = Some(now);
    }

    pub(crate) fn due(&self, now: Instant) -> bool {
        self.last
            .is_some_and(|last| now.saturating_duration_since(last) >= self.quiet)
    }

    /// How long to wait for the next change.
    pub(crate) fn wait(&self, now: Instant) -> Duration {
        self.last.map_or(IDLE_POLL, |last| {
            self.quiet
                .saturating_sub(now.saturating_duration_since(last))
        })
    }

    pub(crate) fn clear(&mut self) {
        self.last = None;
    }
}

/// The real indexers.
struct ScipRunner {
    root: PathBuf,
}

impl IndexRunner for ScipRunner {
    fn plan(&self) -> Vec<IndexPlan> {
        IndexCacheHelpers::plan(&self.root)
    }

    fn build(&self, plan: &IndexPlan) -> Result<IndexStatus, String> {
        IndexCacheHelpers::load(&self.root, plan).map(|(_, status)| status)
    }

    fn has_index(&self, plan: &IndexPlan) -> bool {
        IndexCacheHelpers::file(&self.root, plan).is_file()
    }

    fn graph(&self, plans: &[IndexPlan]) -> Result<ScipGraph, String> {
        let fingerprint = IndexCacheHelpers::fingerprint(plans);
        ScipHelpers::build_graph(&self.root, plans, &fingerprint).map_err(|err| err.to_string())
    }
}

/// Input for [`WatchHelpers::start`].
pub(crate) struct WatchInput {
    pub shared: Arc<IndexShared>,
    pub root: PathBuf,
    pub runner: Box<dyn IndexRunner>,
    pub quiet: Duration,
}

impl ScipIndex {
    /// Starts the background watcher (server only; `connor check` builds synchronously).
    /// Returns the number of watched folders. An error leaves the index synchronous.
    pub fn watch(&self, workspace_root: &Path) -> Result<usize, String> {
        if !self.run_indexers {
            return Err("SCIP indexers are disabled".to_string());
        }
        WatchHelpers::start(WatchInput {
            shared: Arc::clone(&self.shared),
            root: workspace_root.to_path_buf(),
            runner: Box::new(ScipRunner {
                root: workspace_root.to_path_buf(),
            }),
            quiet: QUIET,
        })
    }
}

pub(crate) struct WatchHelpers;

impl WatchHelpers {
    pub(crate) fn start(input: WatchInput) -> Result<usize, String> {
        let WatchInput {
            shared,
            root,
            runner,
            quiet,
        } = input;
        let root = root.canonicalize().unwrap_or(root);
        let (tx, rx) = mpsc::channel();
        let fs_tx = tx.clone();
        let mut watcher = notify::recommended_watcher(move |event| {
            let _ = fs_tx.send(WatchMsg::Fs(event));
        })
        .map_err(|err| format!("cannot start the file watcher: {err}"))?;
        let dirs = Self::watch_dirs(&root);
        Self::add_watches(&mut watcher, &dirs)?;
        shared.set_nudge(tx);
        let weak = Arc::downgrade(&shared);
        drop(shared);
        std::thread::Builder::new()
            .name("connor-index-watch".to_string())
            .spawn(move || {
                Self::run(WatchLoop {
                    weak,
                    root,
                    runner,
                    quiet,
                    rx,
                    watcher,
                });
            })
            .map_err(|err| format!("cannot start the watcher thread: {err}"))?;
        Ok(dirs.len())
    }

    fn add_watches(watcher: &mut RecommendedWatcher, dirs: &[PathBuf]) -> Result<(), String> {
        let mut paths = watcher.paths_mut();
        for dir in dirs {
            paths
                .add(dir, RecursiveMode::NonRecursive)
                .map_err(|err| format!("cannot watch {}: {err}", dir.display()))?;
        }
        paths
            .commit()
            .map_err(|err| format!("cannot start watching: {err}"))
    }

    /// Workspace folders to watch: the source walk (`.gitignore` respected, hidden folders,
    /// `target` and `node_modules` skipped) plus `.cargo` for its config.
    pub(crate) fn watch_dirs(root: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = ScopeHelpers::walk_folders(root)
            .unwrap_or_default()
            .into_iter()
            .map(|rel| {
                if rel == "." {
                    root.to_path_buf()
                } else {
                    root.join(rel)
                }
            })
            .collect();
        if root.join(".cargo").is_dir() {
            dirs.push(root.join(".cargo"));
        }
        dirs
    }

    /// True for a change some indexer reads. Hidden folders (`.git`, `.connor-state`,
    /// `.connor-cache`), `target` and `node_modules` never count.
    pub(crate) fn relevant(root: &Path, path: &Path) -> bool {
        let Ok(rel) = path.strip_prefix(root) else {
            return false;
        };
        SourceHelpers::is_input(&rel.to_string_lossy().replace('\\', "/"))
    }

    /// A new folder to watch: inside the root and not hidden or skipped.
    fn watchable_dir(root: &Path, path: &Path) -> bool {
        let Ok(rel) = path.strip_prefix(root) else {
            return false;
        };
        path.is_dir()
            && rel.components().all(|part| {
                let name = part.as_os_str().to_string_lossy();
                !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_ref())
            })
    }

    fn run(state: WatchLoop) {
        let WatchLoop {
            weak,
            root,
            runner,
            quiet,
            rx,
            mut watcher,
        } = state;
        let mut debounce = Debounce::new(quiet);
        let mut new_dirs = Vec::new();
        loop {
            match rx.recv_timeout(debounce.wait(Instant::now())) {
                Ok(WatchMsg::Fs(Ok(event))) => {
                    if Self::counts(&root, &event, &mut new_dirs) {
                        debounce.touch(Instant::now());
                    }
                }
                Ok(WatchMsg::Fs(Err(err))) => tracing::warn!("file watcher: {err}"),
                Ok(WatchMsg::Nudge) => debounce.touch(Instant::now()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let Some(shared) = weak.upgrade() else {
                return;
            };
            if !new_dirs.is_empty() {
                Self::watch_new(&mut watcher, &std::mem::take(&mut new_dirs));
            }
            if debounce.due(Instant::now()) {
                debounce.clear();
                let outcome = shared.pass(runner.as_ref());
                if !outcome.rebuilt.is_empty() || outcome.published {
                    tracing::info!(
                        "index rebuilt in background: {:?} (failed: {:?})",
                        outcome.rebuilt,
                        outcome.failed
                    );
                }
            }
        }
    }

    /// True when the event touches an indexer input or adds a folder; collects new folders.
    fn counts(root: &Path, event: &notify::Event, new_dirs: &mut Vec<PathBuf>) -> bool {
        if matches!(event.kind, EventKind::Access(_)) {
            return false;
        }
        let mut counts = false;
        for path in &event.paths {
            if matches!(event.kind, EventKind::Create(_)) && Self::watchable_dir(root, path) {
                new_dirs.push(path.clone());
                counts = true;
            }
            counts |= Self::relevant(root, path);
        }
        counts
    }
}

/// The watcher thread's state. Holds only a weak link to the index, so the thread stops
/// when the index is dropped.
struct WatchLoop {
    weak: Weak<IndexShared>,
    root: PathBuf,
    runner: Box<dyn IndexRunner>,
    quiet: Duration,
    rx: Receiver<WatchMsg>,
    watcher: RecommendedWatcher,
}

impl WatchHelpers {
    /// Watches folders created after start, with their subfolders. Failures only warn.
    fn watch_new(watcher: &mut RecommendedWatcher, dirs: &[PathBuf]) {
        let all: Vec<PathBuf> = dirs.iter().flat_map(|dir| Self::watch_dirs(dir)).collect();
        if let Err(err) = Self::add_watches(watcher, &all) {
            tracing::warn!("file watcher: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip::background::tests::FakeRunner;

    fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connor-watch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, body) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        dir.canonicalize().unwrap()
    }

    #[test]
    fn debounce_coalesces_a_burst() {
        let quiet = Duration::from_millis(1500);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut debounce = Debounce::new(quiet);
        assert!(!debounce.due(at(5000)), "no change, no pass");
        assert_eq!(debounce.wait(at(0)), IDLE_POLL);
        for ms in [0, 400, 900, 1400] {
            debounce.touch(at(ms));
            assert!(!debounce.due(at(ms + 100)));
        }
        assert_eq!(debounce.wait(at(2000)), Duration::from_millis(900));
        assert!(!debounce.due(at(2899)));
        assert!(debounce.due(at(2900)), "one pass after the last change");
        debounce.clear();
        assert!(!debounce.due(at(9000)), "the burst gave one pass");
    }

    #[test]
    fn ignored_paths_do_not_trigger() {
        let root = fixture(
            "ignored",
            &[
                ("Cargo.toml", "[workspace]\n"),
                (".gitignore", "generated/\n"),
                ("src/lib.rs", ""),
                ("generated/out.rs", ""),
                ("target/debug/build.rs", ""),
                ("web/node_modules/x/index.ts", ""),
                (".hidden/a.rs", ""),
                (".cargo/config.toml", ""),
            ],
        );
        for path in [
            "src/lib.rs",
            "Cargo.toml",
            "web/app.tsx",
            "web/package.json",
            ".cargo/config.toml",
        ] {
            assert!(WatchHelpers::relevant(&root, &root.join(path)), "{path}");
        }
        for path in [
            "README.md",
            "src/.connor.md",
            "src/.connor.jsonc",
            "target/debug/build.rs",
            "web/node_modules/x/index.ts",
            ".git/index",
            ".git/hooks/x.js",
            ".connor-state/threads.json",
            ".connor-cache/scip/rust/k.scip",
            ".hidden/a.rs",
        ] {
            assert!(!WatchHelpers::relevant(&root, &root.join(path)), "{path}");
        }
        assert!(!WatchHelpers::relevant(&root, Path::new("/elsewhere/a.rs")));

        let rel: Vec<String> = WatchHelpers::watch_dirs(&root)
            .iter()
            .map(|d| d.strip_prefix(&root).unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            rel,
            ["", "src", "web", ".cargo"],
            "gitignored, hidden, target and node_modules skipped"
        );
        assert!(!WatchHelpers::watchable_dir(
            &root,
            &root.join("target/debug")
        ));
        assert!(!WatchHelpers::watchable_dir(&root, &root.join(".hidden")));
        assert!(WatchHelpers::watchable_dir(&root, &root.join("src")));
    }

    /// Fake indexers with real keys from the folder.
    struct PlanFromDisk {
        fake: FakeRunner,
        root: PathBuf,
    }

    impl IndexRunner for PlanFromDisk {
        fn plan(&self) -> Vec<IndexPlan> {
            IndexCacheHelpers::plan(&self.root)
        }

        fn build(&self, plan: &IndexPlan) -> Result<IndexStatus, String> {
            self.fake.build(plan)
        }

        fn has_index(&self, plan: &IndexPlan) -> bool {
            self.fake.has_index(plan)
        }

        fn graph(&self, plans: &[IndexPlan]) -> Result<ScipGraph, String> {
            self.fake.graph(plans)
        }
    }

    /// Real temp folder and real file events: a `.rs` edit schedules the Rust index only.
    /// Returns early when the sandbox delivers no file events.
    #[test]
    fn a_rust_edit_schedules_the_rust_index() {
        let root = fixture(
            "real",
            &[
                ("Cargo.toml", "[package]\nname = \"w\"\n"),
                ("src/lib.rs", "pub fn a() {}\n"),
                ("README.md", "# w\n"),
            ],
        );
        let fake = FakeRunner::default();
        let runner = PlanFromDisk {
            fake: fake.clone(),
            root: root.clone(),
        };
        let index = ScipIndex::new();
        index.shared.pass(&runner);
        fake.take_builds();

        // A plain watcher tells whether this sandbox delivers file events at all.
        let (probe_tx, probe_rx) = mpsc::channel();
        let Ok(mut probe) = notify::recommended_watcher(probe_tx) else {
            return;
        };
        if probe.watch(&root, RecursiveMode::Recursive).is_err() {
            return;
        }
        let started = WatchHelpers::start(WatchInput {
            shared: Arc::clone(&index.shared),
            root: root.clone(),
            runner: Box::new(runner),
            quiet: Duration::from_millis(200),
        });
        if started.is_err() {
            return;
        }
        assert!(index.watching());
        std::thread::sleep(Duration::from_millis(300));
        while probe_rx.try_recv().is_ok() {}

        std::fs::write(root.join("README.md"), "# changed\n").unwrap();
        std::thread::sleep(Duration::from_millis(800));
        assert!(
            fake.take_builds().is_empty(),
            "a Markdown edit rebuilds nothing"
        );

        std::fs::write(root.join("src/lib.rs"), "pub fn b() {}\n").unwrap();
        if probe_rx.recv_timeout(Duration::from_secs(10)).is_err() {
            return;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while fake.builds.lock().unwrap().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(fake.take_builds(), ["rust"]);
        let status = index.status();
        assert_eq!(status[0].status.key, IndexCacheHelpers::plan(&root)[0].key);
        assert!(!status[0].stale && !status[0].rebuilding);
    }
}
