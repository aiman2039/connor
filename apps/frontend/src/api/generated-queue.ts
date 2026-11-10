// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

/**
 * Where a review item is.
 */
export type ItemState = { "kind": "open" } | { "kind": "drafted", answer: string, revised: boolean, } | { "kind": "locked", answer: string, };

/**
 * One decision for the user.
 */
export type ReviewItem = { id: string, title: string, prompt: string, options: Array<string>, state: ItemState, comments: Array<string>, expandedDetail: string | null, targetFiles: Array<string>, };
