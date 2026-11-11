//! The code index that is already on disk, for read-only queries (the agent's
//! `scip_query`). Nothing here runs an indexer or writes a file, so plan mode may use it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::cache::{IndexCacheHelpers, IndexStatus};
use super::{ScipGraph, ScipHelpers, ScipIndex};

/// Graphs kept in memory, newest last. An index file never changes (its name is its key),
/// so the files a graph came from identify it.
const KEPT: usize = 4;

/// Checkout root, its index files (in plan order), and their graph.
type Kept = (PathBuf, Vec<Option<PathBuf>>, Arc<CachedGraph>);
static MEMO: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// The graph of the indexes found on disk, and what it does not cover.
#[derive(Debug, Default)]
pub struct CachedGraph {
    pub graph: ScipGraph,
    /// Indexes (`rust`, `ts <project>`) that were built for older sources: later edits
    /// are not in them.
    pub stale: Vec<String>,
    /// Indexes with no readable file on disk: their code is not in the graph.
    pub missing: Vec<String>,
}

impl CachedGraph {
    /// True when no index was found at all.
    pub fn is_empty(&self) -> bool {
        self.graph.index.is_empty()
    }
}

impl ScipIndex {
    /// The folder of this checkout's index files (`.connor-cache/scip`). A new file there
    /// means a new index.
    pub fn cache_dir(workspace_root: &Path) -> PathBuf {
        IndexCacheHelpers::cache_root(workspace_root)
    }

    /// The graph of the indexes already in the cache (this checkout's, or the main
    /// checkout's for the same sources). Never runs an indexer; an index of older sources
    /// is used and named in `stale`. Blocking: call from `spawn_blocking`.
    pub fn cached(workspace_root: &Path) -> Arc<CachedGraph> {
        let plans = IndexCacheHelpers::plan(workspace_root);
        let found: Vec<Option<(PathBuf, bool)>> = plans
            .iter()
            .map(|plan| IndexCacheHelpers::cached(workspace_root, plan))
            .collect();
        let files: Vec<Option<PathBuf>> = found
            .iter()
            .map(|f| f.as_ref().map(|(path, _)| path.clone()))
            .collect();
        let kept = Self::memo()
            .iter()
            .find(|(root, kept, _)| root == workspace_root && *kept == files)
            .map(|(_, _, graph)| Arc::clone(graph));
        if let Some(kept) = kept {
            return kept;
        }
        let mut out = CachedGraph::default();
        out.graph.fingerprint = IndexCacheHelpers::fingerprint(&plans);
        for (plan, found) in plans.iter().zip(found) {
            let index = found.and_then(|(path, current)| {
                let index = IndexCacheHelpers::decode(&path)
                    .inspect_err(|reason| tracing::warn!("{}: {reason}", plan.label))
                    .ok()?;
                Some((index, current))
            });
            let Some((index, current)) = index else {
                out.missing.push(plan.label.clone());
                continue;
            };
            if !current {
                out.stale.push(plan.label.clone());
            }
            let part = ScipHelpers::graph_from_index(workspace_root, &index, &plan.prefix);
            out.graph.symbols.extend(part.symbols);
            out.graph.refs.extend(part.refs);
            out.graph.index.push(IndexStatus {
                indexer: plan.label.clone(),
                key: plan.key.clone(),
                built_ms: 0,
                from_cache: true,
            });
        }
        out.graph.symbols.sort_by(|a, b| a.id.cmp(&b.id));
        out.graph.symbols.dedup_by(|a, b| a.id == b.id);
        let out = Arc::new(out);
        // A graph with an unreadable or absent file is not kept: the file may appear.
        if out.missing.is_empty() {
            let mut memo = Self::memo();
            memo.retain(|(root, _, _)| root != workspace_root);
            memo.push((workspace_root.to_path_buf(), files, Arc::clone(&out)));
            if memo.len() > KEPT {
                memo.remove(0);
            }
        }
        out
    }

    fn memo() -> MutexGuard<'static, Vec<Kept>> {
        MEMO.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use protobuf::Message;

    use super::*;

    /// A decodable index that defines `one` in `src/lib.rs`.
    fn index_bytes() -> Vec<u8> {
        let mut index = scip::types::Index::new();
        index.metadata = Some(scip::types::Metadata::new()).into();
        let mut doc = scip::types::Document::new();
        doc.relative_path = "src/lib.rs".to_string();
        let mut occurrence = scip::types::Occurrence::new();
        occurrence.symbol = "rust-analyzer cargo demo 0.1.0 lib/one().".to_string();
        occurrence.symbol_roles = 1;
        occurrence.range = vec![0, 7, 10];
        doc.occurrences.push(occurrence);
        index.documents.push(doc);
        index.write_to_bytes().unwrap()
    }

    #[test]
    fn reads_the_index_on_disk_and_says_when_it_is_of_older_sources() {
        let dir = crate::scope::TestRepo::new("scip-cached").canonical();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn one() {}\n").unwrap();
        let none = ScipIndex::cached(&dir);
        assert!(none.is_empty());
        assert_eq!(none.missing, ["rust"]);

        // An index of other sources: used, and named as stale. No file is made or changed.
        let folder = IndexCacheHelpers::cache_root(&dir).join("rust");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("older.scip"), index_bytes()).unwrap();
        let stale = ScipIndex::cached(&dir);
        assert_eq!(stale.stale, ["rust"]);
        assert_eq!(stale.graph.symbols.len(), 1);
        assert_eq!(stale.graph.symbols[0].name, "one");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);

        // The index for the current sources wins.
        let plans = IndexCacheHelpers::plan(&dir);
        std::fs::write(IndexCacheHelpers::file(&dir, &plans[0]), index_bytes()).unwrap();
        let current = ScipIndex::cached(&dir);
        assert!(current.stale.is_empty() && current.missing.is_empty());
        assert!(
            Arc::ptr_eq(&current, &ScipIndex::cached(&dir)),
            "kept in memory"
        );
    }
}
