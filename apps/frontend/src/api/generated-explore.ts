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
sha: string, size: number, binary: boolean, truncated: boolean, text: string, 
/**
 * Under a folder a tool owns (`.git`, `.connor-state`, `target`, …): saving is refused.
 */
read_only: boolean, };

export type ExploredLevel = { path: string, kind: string, nodes: Array<FlowNode>, edges: Array<FlowEdge>, truncated: boolean, 
/**
 * Paths of the children under a tool-owned folder ([`ExplorerHelpers::read_only`]).
 */
readOnly: Array<string>, 
/**
 * Paths of the children named like secrets (`.env*`): listed, never read.
 */
secrets: Array<string>, };

/**
 * The status the file tree shows for one path.
 */
export type TreeGitStatus = "added" | "modified" | "deleted" | "untracked" | "ignored";

/**
 * One path of `git status`: a file, or a folder (`dir`) that is untracked or ignored as a whole.
 */
export type TreeStatusEntry = { 
/**
 * Workspace-relative path with `/`, without a trailing `/`.
 */
path: string, dir: boolean, status: TreeGitStatus, };

/**
 * `GET /api/explore/status`: the git status of the workspace root.
 */
export type TreeStatus = { 
/**
 * False when the root is not a git checkout (then `entries` is empty).
 */
git: boolean, entries: Array<TreeStatusEntry>, };
