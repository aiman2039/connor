//! A block of [`PORTS_PER_WORKTREE`] TCP ports per thread worktree, so dev servers of
//! parallel threads do not clash. Scripts and tools see the first port as `CONNOR_PORT`.
//!
//! The blocks are kept in `.connor-state/worktrees/.ports.json` (`{ "<id>": port }`) under a
//! file lock, so two processes never hand out the same block. A block whose worktree
//! folder is gone is free again. Connor does not check that the ports are free on the
//! machine; it only keeps the blocks of live worktrees apart.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::agent::worktree::{WORKTREES_DIR, WorktreeError};
use crate::scope::AtomicFile;

/// First port of the first block. Below the usual ephemeral port ranges.
pub(crate) const PORT_BASE: u16 = 20_000;
/// Ports per worktree: `CONNOR_PORT` to `CONNOR_PORT + 9`.
pub(crate) const PORTS_PER_WORKTREE: u16 = 10;
/// Blocks in all: ports 20000 to 29999.
const BLOCKS: u16 = 1_000;
const STORE_FILE: &str = ".ports.json";
const LOCK_FILE: &str = ".ports.lock";

pub(crate) struct WorktreePorts;

impl WorktreePorts {
    /// The first port of the worktree's block. A worktree without a block gets the lowest
    /// block that no other live worktree holds.
    pub(crate) fn claim(main_root: &Path, id: &str) -> Result<u16, WorktreeError> {
        Self::locked(main_root, |blocks| {
            if let Some(port) = blocks.get(id) {
                return Ok((*port, false));
            }
            let port = (0..BLOCKS)
                .map(|block| PORT_BASE + block * PORTS_PER_WORKTREE)
                .find(|port| !blocks.values().any(|used| used == port))
                .ok_or_else(|| WorktreeError::Io {
                    path: Self::dir(main_root).join(STORE_FILE).display().to_string(),
                    source: std::io::Error::other("all worktree port blocks are in use"),
                })?;
            blocks.insert(id.to_string(), port);
            Ok((port, true))
        })
    }

    /// Frees the worktree's block.
    pub(crate) fn release(main_root: &Path, id: &str) -> Result<(), WorktreeError> {
        Self::locked(main_root, |blocks| Ok(((), blocks.remove(id).is_some())))
    }

    /// Runs `change` on the blocks of live worktrees (and of `id`s it adds) under the lock.
    /// It returns its result and whether the blocks must be written back.
    fn locked<T>(
        main_root: &Path,
        change: impl FnOnce(&mut BTreeMap<String, u16>) -> Result<(T, bool), WorktreeError>,
    ) -> Result<T, WorktreeError> {
        let dir = Self::dir(main_root);
        let io = |path: &Path, source: std::io::Error| WorktreeError::Io {
            path: path.display().to_string(),
            source,
        };
        std::fs::create_dir_all(&dir).map_err(|source| io(&dir, source))?;
        let lock_path = dir.join(LOCK_FILE);
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|source| io(&lock_path, source))?;
        lock.lock().map_err(|source| io(&lock_path, source))?;
        let store = dir.join(STORE_FILE);
        let mut blocks: BTreeMap<String, u16> = std::fs::read_to_string(&store)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let before = blocks.len();
        blocks.retain(|id, _| dir.join(id).is_dir());
        let (out, changed) = change(&mut blocks)?;
        if changed || blocks.len() != before {
            let text = serde_json::to_string_pretty(&blocks)
                .map_err(|err| io(&store, std::io::Error::other(err)))?;
            AtomicFile::write(&store, text.as_bytes()).map_err(|source| io(&store, source))?;
        }
        Ok(out)
    }

    fn dir(main_root: &Path) -> PathBuf {
        main_root.join(WORKTREES_DIR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(root: &Path, id: &str) {
        std::fs::create_dir_all(root.join(WORKTREES_DIR).join(id)).unwrap();
    }

    #[test]
    fn live_worktrees_get_blocks_that_do_not_overlap() {
        let root = crate::scope::TestRepo::new("ports-blocks").canonical();
        for id in ["a", "b", "c"] {
            live(&root, id);
        }
        let a = WorktreePorts::claim(&root, "a").unwrap();
        let b = WorktreePorts::claim(&root, "b").unwrap();
        assert_eq!(a, PORT_BASE);
        assert_eq!(b, PORT_BASE + PORTS_PER_WORKTREE, "no overlap");
        assert_eq!(
            WorktreePorts::claim(&root, "a").unwrap(),
            a,
            "a block is kept"
        );

        WorktreePorts::release(&root, "a").unwrap();
        assert_eq!(
            WorktreePorts::claim(&root, "c").unwrap(),
            a,
            "released block"
        );

        std::fs::remove_dir_all(root.join(WORKTREES_DIR).join("b")).unwrap();
        live(&root, "d");
        assert_eq!(
            WorktreePorts::claim(&root, "d").unwrap(),
            b,
            "the block of a removed worktree folder is free again"
        );
    }

    #[test]
    fn parallel_claims_never_share_a_block() {
        let root = crate::scope::TestRepo::new("ports-parallel").canonical();
        let ids: Vec<String> = (0..16).map(|i| format!("t{i}")).collect();
        for id in &ids {
            live(&root, id);
        }
        let mut ports: Vec<u16> = std::thread::scope(|scope| {
            let handles: Vec<_> = ids
                .iter()
                .map(|id| scope.spawn(|| WorktreePorts::claim(&root, id).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        ports.sort_unstable();
        ports.dedup();
        assert_eq!(ports.len(), ids.len());
    }
}
