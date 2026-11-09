//! Keeps the last built graph of each mode, so a request that changes nothing does not
//! rebuild it. An entry is reused only while every input of its build is unchanged: the
//! SCIP index generation, the git commit, repo trust, and each file the build can read.

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use super::{GraphHelpers, GraphMode, VersionedGraph};
use crate::error::BackendError;
use crate::scip::ScipIndex;
use crate::scope::RepoTrust;

/// Folders the stamp skips. Hidden folders hold no input of a build (only `.connor-state`,
/// `.git` and the like), and every walk skips these two. Hidden files do count.
const STAMP_SKIPPED_DIRS: &[&str] = &["target", "node_modules"];

/// The inputs of one build. Read before the build: a change during the build then gives
/// a different key on the next request, so the result is not reused.
#[derive(PartialEq, Eq)]
struct GraphKey {
    /// [`ScipIndex::generation`]; 0 for the files mode, which uses no index.
    index_generation: u64,
    commit: String,
    trusted: bool,
    /// Path, size and modified time of each file.
    files: [u8; 32],
}

impl GraphKey {
    fn current(workspace_root: &Path, mode: GraphMode, scip: &ScipIndex) -> Self {
        Self {
            index_generation: if mode == GraphMode::Files {
                0
            } else {
                scip.generation()
            },
            commit: GraphHelpers::commit(workspace_root),
            trusted: RepoTrust::is_trusted(workspace_root),
            files: Self::files_stamp(workspace_root),
        }
    }

    /// Hash over every file under `workspace_root`. A symlink counts with its target's
    /// size and time and is not followed.
    fn files_stamp(workspace_root: &Path) -> [u8; 32] {
        let mut hasher = Sha256::new();
        let mut folders = vec![workspace_root.to_path_buf()];
        while let Some(folder) = folders.pop() {
            let Ok(read) = std::fs::read_dir(&folder) else {
                continue;
            };
            let mut entries: Vec<std::fs::DirEntry> = read.flatten().collect();
            entries.sort_by_key(std::fs::DirEntry::file_name);
            for entry in entries {
                let path = entry.path();
                hasher.update(path.as_os_str().as_encoded_bytes());
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    if !Self::skipped(&entry.file_name().to_string_lossy()) {
                        folders.push(path);
                    }
                    continue;
                }
                let meta = if kind.is_symlink() {
                    std::fs::metadata(&path)
                } else {
                    entry.metadata()
                };
                if let Ok(meta) = meta {
                    hasher.update(meta.len().to_le_bytes());
                    let modified = meta
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |since| since.as_nanos());
                    hasher.update(modified.to_le_bytes());
                }
            }
        }
        hasher.finalize().into()
    }

    fn skipped(name: &str) -> bool {
        name.starts_with('.') || STAMP_SKIPPED_DIRS.contains(&name)
    }
}

struct CachedGraph {
    key: GraphKey,
    graph: VersionedGraph,
}

/// One slot per [`GraphMode`]. A slot is locked for its whole build, so concurrent
/// requests for one mode build once.
#[derive(Default)]
pub struct GraphCache {
    slots: [Mutex<Option<CachedGraph>>; 3],
}

impl GraphCache {
    /// The graph for the current inputs, from the cache when they did not change.
    /// Blocking: runs git, cargo, and SCIP indexers. Call from `spawn_blocking`.
    pub fn load(
        &self,
        workspace_root: &Path,
        mode: GraphMode,
        scip: &ScipIndex,
    ) -> Result<VersionedGraph, BackendError> {
        self.load_with(
            mode,
            || GraphKey::current(workspace_root, mode, scip),
            || GraphHelpers::build(workspace_root, mode, scip),
        )
    }

    fn load_with(
        &self,
        mode: GraphMode,
        current_key: impl FnOnce() -> GraphKey,
        build: impl FnOnce() -> Result<VersionedGraph, BackendError>,
    ) -> Result<VersionedGraph, BackendError> {
        let mut slot = self.slots[Self::slot(mode)]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let key = current_key();
        if let Some(cached) = slot.as_ref().filter(|cached| cached.key == key) {
            return Ok(cached.graph.clone());
        }
        let graph = build()?;
        *slot = Some(CachedGraph {
            key,
            graph: graph.clone(),
        });
        Ok(graph)
    }

    fn slot(mode: GraphMode) -> usize {
        match mode {
            GraphMode::Files => 0,
            GraphMode::Functions => 1,
            GraphMode::Components => 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn repo() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-graph-cache-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        dir
    }

    /// Loads through the cache, counting real builds.
    fn load(cache: &GraphCache, root: &Path, mode: GraphMode, builds: &AtomicUsize) {
        let scip = ScipIndex::without_indexers();
        counted(cache, root, mode, &scip, builds);
    }

    fn counted(
        cache: &GraphCache,
        root: &Path,
        mode: GraphMode,
        scip: &ScipIndex,
        builds: &AtomicUsize,
    ) -> VersionedGraph {
        cache
            .load_with(
                mode,
                || GraphKey::current(root, mode, scip),
                || {
                    builds.fetch_add(1, Ordering::SeqCst);
                    GraphHelpers::build(root, GraphMode::Files, scip)
                },
            )
            .unwrap()
    }

    #[test]
    fn a_second_load_without_changes_reuses_the_graph() {
        let root = repo();
        let (cache, builds) = (GraphCache::default(), AtomicUsize::new(0));
        load(&cache, &root, GraphMode::Files, &builds);
        load(&cache, &root, GraphMode::Files, &builds);
        assert_eq!(builds.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_changed_or_new_file_rebuilds_the_graph() {
        let root = repo();
        let (cache, builds) = (GraphCache::default(), AtomicUsize::new(0));
        let scip = ScipIndex::without_indexers();
        counted(&cache, &root, GraphMode::Files, &scip, &builds);

        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        counted(&cache, &root, GraphMode::Files, &scip, &builds);
        assert_eq!(builds.load(Ordering::SeqCst), 2, "changed file");

        std::fs::write(root.join("b.txt"), "new\n").unwrap();
        let graph = counted(&cache, &root, GraphMode::Files, &scip, &builds);
        assert_eq!(builds.load(Ordering::SeqCst), 3, "new file");
        assert!(graph.nodes.iter().any(|n| n.title.contains("b.txt")));
    }

    #[test]
    fn a_new_commit_rebuilds_the_graph() {
        let root = repo();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(status.status.success());
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        let (cache, builds) = (GraphCache::default(), AtomicUsize::new(0));
        load(&cache, &root, GraphMode::Files, &builds);
        load(&cache, &root, GraphMode::Files, &builds);
        git(&["commit", "-q", "--allow-empty", "-m", "two"]);
        load(&cache, &root, GraphMode::Files, &builds);
        assert_eq!(builds.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_new_index_rebuilds_the_graph_of_the_modes_that_use_it() {
        let root = repo();
        let (cache, builds) = (GraphCache::default(), AtomicUsize::new(0));
        let scip = ScipIndex::without_indexers();
        counted(&cache, &root, GraphMode::Components, &scip, &builds);
        counted(&cache, &root, GraphMode::Files, &scip, &builds);
        assert_eq!(builds.load(Ordering::SeqCst), 2);

        scip.publish_for_test();
        counted(&cache, &root, GraphMode::Components, &scip, &builds);
        assert_eq!(builds.load(Ordering::SeqCst), 3, "the index changed");
        counted(&cache, &root, GraphMode::Files, &scip, &builds);
        assert_eq!(builds.load(Ordering::SeqCst), 3, "files use no index");
    }

    #[test]
    fn a_graph_built_during_a_rescan_is_not_served_after_it() {
        let root = repo();
        let (cache, builds) = (GraphCache::default(), AtomicUsize::new(0));
        let scip = ScipIndex::without_indexers();
        cache
            .load_with(
                GraphMode::Components,
                || GraphKey::current(&root, GraphMode::Components, &scip),
                || {
                    builds.fetch_add(1, Ordering::SeqCst);
                    // The rescan ends while this build still uses the old index.
                    scip.publish_for_test();
                    GraphHelpers::build(&root, GraphMode::Files, &scip)
                },
            )
            .unwrap();
        counted(&cache, &root, GraphMode::Components, &scip, &builds);
        assert_eq!(
            builds.load(Ordering::SeqCst),
            2,
            "the old result is dropped"
        );
        counted(&cache, &root, GraphMode::Components, &scip, &builds);
        assert_eq!(builds.load(Ordering::SeqCst), 2, "the new result is kept");
    }

    #[test]
    fn a_failed_build_is_not_kept() {
        let root = repo();
        let cache = GraphCache::default();
        let scip = ScipIndex::without_indexers();
        let failed = cache.load_with(
            GraphMode::Files,
            || GraphKey::current(&root, GraphMode::Files, &scip),
            || {
                Err(BackendError::Provider {
                    reason: "no".to_string(),
                })
            },
        );
        assert!(failed.is_err());
        let builds = AtomicUsize::new(0);
        counted(&cache, &root, GraphMode::Files, &scip, &builds);
        assert_eq!(builds.load(Ordering::SeqCst), 1);
    }
}
