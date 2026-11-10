// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

/**
 * One index of the current graph plus its background state.
 */
export type LiveIndexStatus = { 
/**
 * The sources changed after this index was built; the graph uses the old index.
 */
stale: boolean, 
/**
 * The watcher runs this indexer now.
 */
rebuilding: boolean, 
/**
 * Why the last background rebuild of this indexer failed; cleared by a success.
 */
lastError: string | null, 
/**
 * `rust` or `ts <project>`.
 */
indexer: string, 
/**
 * Cache key: changes only when this indexer's inputs change.
 */
key: string, 
/**
 * Wall time to get the index (run the indexer or read the cache, then decode).
 */
builtMs: number, 
/**
 * True when the index came from the cache without running the indexer.
 */
fromCache: boolean, };

/**
 * How one index of a [`super::ScipGraph`] was obtained.
 */
export type IndexStatus = { 
/**
 * `rust` or `ts <project>`.
 */
indexer: string, 
/**
 * Cache key: changes only when this indexer's inputs change.
 */
key: string, 
/**
 * Wall time to get the index (run the indexer or read the cache, then decode).
 */
builtMs: number, 
/**
 * True when the index came from the cache without running the indexer.
 */
fromCache: boolean, };
