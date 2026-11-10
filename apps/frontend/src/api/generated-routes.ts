// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

import type { AgentDecision, AgentEvent, ApplyOutcome, Approval, MentionSkip, TodoItem, TurnGateView, UsageReport } from './generated-agent';
import type { CheckClaim, CheckCoverage, CheckCycle, CheckDiagnostic, CheckException, CheckSnapshot, EvidenceSummary } from './generated-check';
import type { HarnessConfig, SettingLock, ToggleDef } from './generated-config';
import type { InstanceStatus, ModelChoice, Provider, StopReason } from './generated-llm';
import type { ReviewItem } from './generated-queue';
import type { LiveIndexStatus } from './generated-scip';
import type { FlowEdge, FlowNode, InferredEdgeMeta } from './generated-scope';
import type { SpecView, StatementProposal } from './generated-spec';

export type GraphApiResponse = { version: number, mode: string, commit: string, workspaceRoot: string, nodes: Array<FlowNode>, edges: Array<FlowEdge>, source: string, warning?: string, 
/**
 * Components mode: declared `uses` edges (see `VersionedGraph::declared`).
 */
declared?: Array<FlowEdge>, 
/**
 * How each SCIP index behind the graph was obtained; empty when the mode uses none.
 */
index: Array<LiveIndexStatus>, 
/**
 * Components mode: what the graph was built from; `/api/check` has the same fields.
 */
snapshot?: CheckSnapshot, };

/**
 * The declared dependencies of one component, from its spec or `.connor.jsonc`.
 */
export type ComponentIntent = { component: string, 
/**
 * The file the intent comes from: `.connor.md`, else `.connor.jsonc`.
 */
file: string, uses: Array<string>, never: Array<string>, };

/**
 * `connor check` for the chart overlays: findings, each component's declared intent,
 * the parsed specs, and the claims with their verdicts.
 */
export type CheckResponse = { diagnostics: Array<CheckDiagnostic>, intents: Array<ComponentIntent>, specs: Array<SpecView>, cycles: Array<CheckCycle>, evidence: EvidenceSummary, claims: Array<CheckClaim>, exceptions: Array<CheckException>, snapshot: CheckSnapshot, coverage: CheckCoverage, index: Array<LiveIndexStatus>, 
/**
 * Set by `?component=` or `?scope=`: the component whose findings the reply keeps.
 */
component?: string, };

/**
 * `GET /api/check/explain/{code}`: the page of `connor check --explain <code>`.
 */
export type CodeExplanation = { 
/**
 * The code in upper case, e.g. `C0004`.
 */
code: string, 
/**
 * The full explanation page.
 */
text: string, };

/**
 * A staged answer targets a file outside the thread's scope; nothing was saved.
 */
export type BlockedTarget = { targetPath: string, activeScope: string, reason: string, };

export type UsageLogEntry = { id: string, timestampMs: number, model: string, source: string, scopeFolder: string, inputTokens: number, outputTokens: number, cachedTokens: number, 
/**
 * True when the token counts are estimates: no model answered this request.
 */
estimated: boolean, injectedAgentsFiles: Array<string>, compiledSystemPrompt: string, };

/**
 * One entry of `GET /api/agent/models`.
 */
export type AgentModelOption = { 
/**
 * `openrouter`, or a named API instance `openrouter:work`.
 */
provider: string, model: string, label: string, };

/**
 * `GET /api/agent/models`: what a thread can run on.
 */
export type AgentModels = { 
/**
 * The server's model (`CONNOR_PROVIDER` / `CONNOR_MODEL`); `None` when it has no key.
 */
default: ModelChoice | null, 
/**
 * Curated models of each provider and named API instance with a key, plus the
 * default. Any other model id of those providers is accepted too.
 */
available: Array<AgentModelOption>, 
/**
 * Providers with a key, in display order.
 */
providers: Array<Provider>, 
/**
 * CLI provider instances (`~/.connor/providers.jsonc`) with their status. A thread
 * moves to one with provider `cli:<id>`; its new session gets the history handoff.
 */
instances: Array<InstanceStatus>, 
/**
 * `model.*` keys that the managed settings lock: a choice with another value is
 * refused.
 */
locks: Array<SettingLock>, 
/**
 * What `model.provider` names (`anthropic`, `openrouter:work`, `cli:claude-work`):
 * a new thread starts on it. Absent when the setting is not valid.
 */
defaultProvider?: string, 
/**
 * Why `model.provider` cannot be used (an unknown instance).
 */
defaultError?: string, };

export type AgentWorktree = { 
/**
 * Repo-relative folder, `.connor-state/worktrees/<id>`.
 */
path: string, 
/**
 * `connor/<id>`. Connor never merges it: `git merge connor/<id>` or open a pull request.
 */
branch: string, 
/**
 * The commit the branch started from.
 */
base: string, 
/**
 * `false` after removal; the next run restores it from the branch.
 */
exists: boolean, 
/**
 * Its `scripts.setup` ran and failed (the thread notice has the output).
 */
setupFailed: boolean, };

/**
 * What `POST …/apply` did, and the thread after it.
 */
export type ApplyReply = { outcome: ApplyOutcome, thread: AgentThreadView, };

/**
 * One symbol definition.
 */
export type SymbolHit = { name: string, 
/**
 * SCIP kind (`Function`, `Struct`, …); `UnspecifiedKind` for TypeScript.
 */
kind: string, 
/**
 * Repo-relative file.
 */
file: string, 
/**
 * 1-based definition line.
 */
line: number, };

export type RepoSearch = { 
/**
 * Repo-relative folders, best first.
 */
folders: Array<string>, 
/**
 * Repo-relative files, best first.
 */
files: Array<string>, 
/**
 * Symbol definitions, best first.
 */
symbols: Array<SymbolHit>, 
/**
 * Why symbols are missing (no SCIP index), else `None`.
 */
symbolsNote: string | null, };

/**
 * `{"ok": true}`: the request did what it asked.
 */
export type OkReply = { ok: boolean, };

/**
 * How the last model call ended.
 */
export type LastCall = "ok" | "failed";

/**
 * How the server's default model stands (`GET /api/health`).
 */
export type ModelHealth = { ok: boolean, 
/**
 * `provider model`, or why there is no model.
 */
detail: string, 
/**
 * How the last model call ended (`ok` or `failed`); absent before the first call.
 */
lastCall?: LastCall, 
/**
 * The reason of the last failed call.
 */
lastError?: string, };

/**
 * `GET /api/health`.
 */
export type HealthReply = { ok: boolean, workspaceRoot: string, 
/**
 * The checked-out branch of the workspace root; absent when HEAD is detached or the
 * root is not in git.
 */
branch?: string, model: ModelHealth, turnGate: TurnGateView, };

/**
 * `GET /api/config/defaults`: the toggles of the harness config and its default.
 */
export type ConfigDefaults = { rules: Array<ToggleDef>, skills: Array<ToggleDef>, hooks: Array<ToggleDef>, defaultConfig: HarnessConfig, };

/**
 * `GET /api/usage`.
 */
export type UsageReply = { totals: { [key in string]: number }, logs: Array<UsageLogEntry>, 
/**
 * Usage per thread and provider instance, with the estimated cost.
 */
threads: UsageReport, };

/**
 * `GET /api/index`.
 */
export type IndexReply = { 
/**
 * The index watcher runs.
 */
watching: boolean, indexes: Array<LiveIndexStatus>, };

/**
 * A node position on the chart.
 */
export type LayoutPoint = { x: number, y: number, };

/**
 * `GET /api/graph/layout`: the saved positions of one graph mode.
 */
export type LayoutReply = { mode: string, positions: { [key in string]: LayoutPoint }, };

/**
 * `POST /api/graph/layout`.
 */
export type LayoutSaved = { ok: boolean, mode: string, };

/**
 * A model edge that failed validation, with the reasons.
 */
export type RejectedEdge = { edge: InferredEdgeMeta, errors: Array<string>, };

/**
 * `POST /api/graph/infer`: the model's edges of one component.
 */
export type InferReply = { 
/**
 * New edges stored for review.
 */
added: number, proposals: Array<InferredEdgeMeta>, rejected: Array<RejectedEdge>, };

/**
 * `PUT /api/file`: the hash of the saved text.
 */
export type FileSaved = { sha: string, };

/**
 * `POST /api/compile`: the system prompt and the `AGENTS.md` files in it.
 */
export type CompiledPrompt = { prompt: string, injectedAgentsFiles: Array<string>, };

/**
 * Why the fixed proposal was used instead of the model's; `null` when no model was asked.
 */
export type FallbackWarning = string | null;

/**
 * `POST /api/expand`: proposed child components of a node.
 */
export type ExpandReply = { nodes: Array<FlowNode>, 
/**
 * `model` or `deterministic`.
 */
source: string, 
/**
 * Absent when the model's proposal was used.
 */
warning?: FallbackWarning, };

/**
 * The node fields a revise rewrote.
 */
export type RevisedNode = { title: string, 
/**
 * The summary shown: the current one until the user accepts the new one.
 */
oneLiner: string, paragraph: string, spec: Array<string>, };

/**
 * `POST /api/revise`.
 */
export type ReviseReply = { node: RevisedNode, 
/**
 * The model's statements and summary, written only when the user accepts them.
 */
statements: StatementProposal | null, source: string, warning: string | null, };

/**
 * `POST /api/graph/approve-facts`.
 */
export type FactsApproved = { ok: boolean, component: string, factsHash: string, 
/**
 * What changed since the last approval; `null` for the first one.
 */
changes: string | null, };

/**
 * One component a refresh could not rewrite.
 */
export type RefreshFailure = { component: string, error: string, };

/**
 * `POST /api/graph/refresh`.
 */
export type RefreshResult = { refreshed: Array<string>, failed: Array<RefreshFailure>, 
/**
 * Statements the model proposed, written only when the user accepts them.
 */
statements: Array<StatementProposal>, };

/**
 * `POST /api/graph/statements`.
 */
export type StatementsWritten = { 
/**
 * A spec line or the purpose changed.
 */
written: boolean, };

/**
 * A finding the edit adds or removes.
 */
export type PreviewFinding = { code: string, component: string | null, target: string | null, message: string, };

/**
 * The check before and after the edit.
 */
export type SpecPreview = { 
/**
 * Findings now.
 */
before: number, 
/**
 * Findings with the edit applied.
 */
after: number, added: Array<PreviewFinding>, removed: Array<PreviewFinding>, };

/**
 * `POST /api/spec/propose`: the reviewed diff. Nothing is written.
 */
export type SpecProposal = { component: string, 
/**
 * Repo-relative `.connor.md`.
 */
file: string, 
/**
 * SHA-256 of the file now; `apply` refuses when the file changed since.
 */
base: string, 
/**
 * Unified diff of the file.
 */
diff: string, 
/**
 * The rules the edit makes stricter and looser, in words (`SpecDiff`).
 */
tightens: Array<string>, weakens: Array<string>, preview: SpecPreview, };

/**
 * `POST /api/spec/apply`.
 */
export type SpecApplied = { file: string, 
/**
 * SHA-256 of the written file.
 */
sha: string, };

/**
 * A thread's queue as the UI shows it.
 */
export type ThreadQueue = { threadId: string, title: string | null, scope: string, goal: string, items: Array<ReviewItem>, active: number, lastReply: string | null, };

/**
 * The result of a submit.
 */
export type QueueSubmitResult = { queue: ThreadQueue, 
/**
 * Answers submitted.
 */
saved: number, 
/**
 * Set when a staged answer targets a file outside the scope; nothing was saved.
 */
blocked: BlockedTarget | null, 
/**
 * The `unverified` lines the answers would add to the scope's `.connor.md`; nothing
 * was saved. Submit again with `statements` to accept (all or some) or reject (`[]`).
 */
confirm: StatementProposal | null, };

/**
 * One line of the conversation as the UI shows it.
 */
export type TranscriptEntry = { "kind": "user", text: string, } | { "kind": "assistant", text: string, 
/**
 * Set on the last text of a finished turn: pass it as `keep` to fork here.
 */
fork_at?: number, } | { "kind": "tool_call", id: string, name: string, input: unknown, } | { "kind": "tool_result", id: string, content: string, is_error: boolean, } | { "kind": "notice", text: string, } | { "kind": "event", event: AgentEvent, } | { "kind": "image", sha256: string, media_type: string, name: string | null, width: number | null, height: number | null, bytes: number, };

export type AgentThreadView = { id: string, scope: string, goal: string, 
/**
 * The thread's own name (`/rename`); `None` = lists show the goal.
 */
title: string | null, provider: string, model: string, 
/**
 * The thread's own effort (`/effort`); `None` = the server default.
 */
effort: string | null, 
/**
 * The thread this one was forked or handed off from.
 */
parent: string | null, pending: Approval | null, 
/**
 * The delegated child thread that asks for `pending`; the decision resumes it.
 */
pendingChild: string | null, transcript: Array<TranscriptEntry>, 
/**
 * Summary of compacted turns (editable).
 */
summary: string | null, 
/**
 * Tokens the last model call used.
 */
contextTokens: number, 
/**
 * `[context]` notes waiting for the next message (editable until it is sent).
 */
pendingContext: string | null, 
/**
 * Plan mode: writes and commands that are not read-only are refused.
 */
plan: boolean, 
/**
 * The model's todo list (`todo` tool).
 */
todos: Array<TodoItem>, 
/**
 * The thread's git worktree; `None` = it runs in the main tree.
 */
worktree: AgentWorktree | null, 
/**
 * Things the user should know about this response (e.g. what a fork did not carry over).
 */
notices?: Array<string>, 
/**
 * A run is in progress on this server: follow it on `GET …/events`.
 */
running: boolean, };

export type MentionsResponse = { 
/**
 * The text to send (`@@` is now `@`).
 */
message: string, attached: Array<string>, skipped: Array<MentionSkip>, 
/**
 * One line for the user, e.g. `attached: 2 files (a.rs, b.md)`; `None` = no files.
 */
summary: string | null, thread: AgentThreadView, };

/**
 * `POST /api/agent/threads/{id}/start`: the run goes on in the background.
 */
export type AgentRunStarted = { running: boolean, thread: AgentThreadView, };

/**
 * The last `GET …/events` message of a run that failed: why, and the thread as saved.
 */
export type AgentRunFailed = { error: string, thread: AgentThreadView, };

/**
 * One pasted or dropped image: base64 (or a `data:` URL). The type is checked from the
 * bytes; `media_type` is only a hint.
 */
export type ImageBody = { media_type?: string, data: string, name?: string, };

/**
 * `POST /api/agent/threads/{id}/messages`: the text and the images attached to it.
 */
export type AgentSendBody = { text: string, images?: Array<ImageBody>, };

export type AgentDecisionBody = { decision: AgentDecision, };

/**
 * `POST /api/agent/threads/{id}/command`: a `!cmd` from the composer.
 */
export type AgentCommandBody = { argv: Array<string>, };

/**
 * `POST /api/agent/threads/{id}/compact`; the body is optional.
 */
export type AgentCompactBody = { 
/**
 * What the summary must keep in detail (e.g. "keep the API decisions").
 */
focus?: string, };

/**
 * `POST /api/agent/threads/{id}/start`: starts a run without waiting for it.
 */
export type AgentStartBody = { "message": AgentSendBody } | { "decision": AgentDecisionBody } | { "command": AgentCommandBody } | { "compact": AgentCompactBody };

/**
 * `POST /api/agent/threads/{id}/fork`.
 */
export type AgentForkBody = { 
/**
 * Messages to keep (a `forkAt` value from the transcript); omitted = all finished turns.
 */
keep?: number, scope?: string, goal?: string, 
/**
 * `full` (default) copies the messages; `summary` then compacts them (needs a model).
 */
mode?: string, 
/**
 * Provider for the fork; default: the source thread's.
 */
provider?: string, 
/**
 * Model for the fork; default: the source thread's.
 */
model?: string, };

export type AgentRunResponse = { events: Array<AgentEvent>, thread: AgentThreadView, } & ({ "end": "done", stop: StopReason, } | { "end": "paused", approval: Approval, } | { "end": "step_limit" } | { "end": "blocked", reason: string, } | { "end": "cancelled" });

/**
 * The last `GET …/events` message (event `end`): the run's result without its events
 * (the stream sent them), `{"idle": true}` when no run is in progress, or a failure.
 */
export type AgentRunEnded = AgentRunResponse | { idle: boolean, } | AgentRunFailed;
