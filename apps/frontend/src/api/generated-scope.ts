// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

/**
 * Whether a human accepted a component's description. Stored in `.connor.jsonc`.
 */
export type ComponentStatus = "draft" | "approved";

/**
 * How a component's description relates to the current code facts.
 */
export type Freshness = { "state": "unreviewed" } | { "state": "fresh" } | { "state": "stale", reason: string, };

export type FlowNode = { id: string, slug: string, folder: string, parent: string | null, title: string, oneLiner: string, paragraph: string, spec: Array<string>, hasAgentsMd: boolean, hasConnorFile: boolean, 
/**
 * `status` from `.connor.jsonc`; `draft` when absent.
 */
status: ComponentStatus, 
/**
 * The description against the current code facts (components mode).
 */
freshness: Freshness, x: number, y: number, 
/**
 * `folder`, `file`, or a symbol kind such as `fn`, `struct`, `class`.
 */
kind: string, 
/**
 * 1-based line number for symbol nodes.
 */
line: number | null, 
/**
 * Detected language label for file nodes.
 */
language: string | null, 
/**
 * Direct entry count for folder nodes.
 */
childCount: number, 
/**
 * Line count for file nodes; summed line count for folder nodes.
 */
loc: number, 
/**
 * Signature text for symbol nodes (from SCIP or tree-sitter).
 */
signature: string | null, 
/**
 * True for entry points (HTTP routes, `main`, public APIs).
 */
entry: boolean, 
/**
 * Component role for filtering (`rust-crate`, `rust-module`, `ts-package`, `root`,
 * `folder`); set on component nodes only.
 */
role?: string, };

export type FlowEdge = { from: string, to: string, kind: string, label: string | null, evidence: string | null, inferred: boolean, 
/**
 * Type or signature that crosses this edge, when known.
 */
dataType: string | null, 
/**
 * Components mode: where the component pair of this edge is known from. Empty in
 * the other modes.
 */
marks?: Array<EdgeMark>, };

/**
 * Where a chart edge is known from. An edge can carry more than one mark.
 */
export type EdgeMark = "declared" | "code" | "runtime";

export type InferredEdgeMeta = { to: string, label: string, dataType: string | null, 
/**
 * Required `file:line` citation for Archify-style evidence validation.
 */
evidence: string, approved: boolean, };

/**
 * `.connor.jsonc` `prompt`: fixed text around prompts. Every field is optional.
 */
export type PromptWrapFields = { systemPrefix?: string, systemSuffix?: string, userPrefix?: string, userSuffix?: string, };

/**
 * When a hook runs.
 */
export type HookEvent = "user_prompt_submit" | "pre_tool" | "post_tool" | "turn_end";

/**
 * One hook in `.connor.jsonc` `hooks`.
 */
export type HookEntry = { event: HookEvent, 
/**
 * Program and arguments, run from the repo root without a shell.
 */
command: Array<string>, 
/**
 * For `pre_tool` / `post_tool`: only these tools. Empty = all tools.
 */
tools?: Array<string>, timeoutSecs?: number, };

/**
 * One `.connor.jsonc` `checks` entry.
 */
export type ComponentCheck = { 
/**
 * Program and arguments, run from the repo root without a shell.
 */
command: Array<string>, 
/**
 * Default 300.
 */
timeoutSecs?: number, };

/**
 * One `.connor.jsonc` `mcp` entry: a stdio MCP server.
 */
export type McpServerConfig = { 
/**
 * Program and arguments, run from the repo root without a shell.
 */
command: Array<string>, 
/**
 * Extra environment variables for the server.
 */
env?: { [key in string]: string }, 
/**
 * Only these tools are given to the model. Absent = all tools of the server.
 */
tools?: Array<string>, 
/**
 * Seconds to start the server and list its tools. Default 20.
 */
startTimeoutSecs?: number, 
/**
 * Seconds for one tool call. Default 60.
 */
callTimeoutSecs?: number, };
