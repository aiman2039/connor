// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

import type { FlowEdge, FlowNode } from './generated-scope';

export type TraceResult = { from: string, 
/**
 * Node ids in deterministic breadth-first visit order.
 */
order: Array<string>, nodes: Array<FlowNode>, edges: Array<FlowEdge>, };

export type HeatReport = { 
/**
 * Human-readable range, e.g. `HEAD~10..working tree`.
 */
range: string, 
/**
 * Changed-file count per component folder (only components with changes).
 */
components: Record<string, number>, };

export type GraphDiff = { base: string, baseCommit: string, 
/**
 * Component folders.
 */
addedNodes: Array<string>, removedNodes: Array<string>, 
/**
 * `[from, to]` declared dependencies (`uses` / `declaredDeps`).
 */
addedEdges: Array<[string, string]>, removedEdges: Array<[string, string]>, };
