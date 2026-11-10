// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

import type { FlowEdge, FlowNode } from './generated-scope';

/**
 * A file's first bytes for the Inspector.
 */
export type FilePreview = { path: string, 
/**
 * SHA-256 of the whole file; send it back when saving to detect conflicts.
 */
sha: string, size: number, binary: boolean, truncated: boolean, text: string, };

export type ExploredLevel = { path: string, kind: string, nodes: Array<FlowNode>, edges: Array<FlowEdge>, truncated: boolean, };
