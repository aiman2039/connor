// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

/**
 * Calls observed from one component into another.
 */
export type RuntimeEdge = { from: string, to: string, 
/**
 * Observed calls (span starts and events across the boundary).
 */
count: number, 
/**
 * Up to five span names that crossed the boundary, first seen first.
 */
examples: Array<string>, };

/**
 * Result of one trace import.
 */
export type RuntimeReport = { 
/**
 * Sorted by `from`, then `to`.
 */
edges: Array<RuntimeEdge>, 
/**
 * Records whose location maps to no component.
 */
unmapped: number, 
/**
 * JSON records read.
 */
records: number, 
/**
 * Lines that are not a JSON object (skipped).
 */
skipped: number, };
