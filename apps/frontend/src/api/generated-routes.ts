// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

import type { AgentDecision, AgentEvent, ApplyMethod, ApplyOutcome, Approval, CommandRule, ContextUse, GrantKind, MentionSkip, PlanProposal, QuestionAnswer, QueuedMessage, TodoItem, TurnGateView, UsageReport } from './generated-agent';
import type { CheckClaim, CheckCoverage, CheckCycle, CheckDiagnostic, CheckException, CheckSnapshot, EvidenceSummary } from './generated-check';
import type { HarnessConfig, ModelOverride, SettingLock } from './generated-config';
import type { CatalogModel, InstanceStatus, ModelChoice, Provider, StopReason } from './generated-llm';
import type { ReviewItem } from './generated-queue';
import type { LiveIndexStatus } from './generated-scip';
import type { ComponentCheck, FlowEdge, FlowNode, HookEntry, InferredEdgeMeta, McpServerConfig, PromptWrapFields } from './generated-scope';
import type { SpecEdit, SpecView, StatementProposal } from './generated-spec';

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
 * A lead's `wait_threads` that a restart of `connor serve` interrupted (#657). Nothing
 * runs until the user resumes it (`{"resume_wait": {}}`).
 */
export type InterruptedWaitView = { 
/**
 * The threads it waits on.
 */
threads: number, 
/**
 * Seconds left before its deadline; `0` = the wait ends at once on resume.
 */
remainingSecs: number, };

/**
 * What `POST …/apply` did, and the thread after it.
 */
export type ApplyReply = { outcome: ApplyOutcome, thread: AgentThreadView, };

/**
 * `GET` / `POST /api/agent/threads/{id}/terminal`.
 */
export type WorktreeTerminal = { 
/**
 * The worktree folder, absolute.
 */
path: string, 
/**
 * `cd '<path>'`, quoted for a POSIX shell.
 */
cd: string, 
/**
 * This server can open a terminal app there (macOS only); else offer Copy cd only.
 */
canOpen: boolean, };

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
 * One transcript line that holds every term.
 */
export type ThreadSearchMatch = { 
/**
 * Index in the thread's transcript as `GET …/threads/{id}` returns it.
 */
index: number, 
/**
 * The line's kind: `user`, `assistant`, `tool_result`, `notice` or `reasoning`.
 */
kind: string, 
/**
 * The line around the first term, on one line.
 */
snippet: string, };

/**
 * One thread that matches.
 */
export type ThreadSearchHit = { id: string, title: string | null, goal: string, 
/**
 * The first user message, on one line (names a thread with no title or goal).
 */
preview: string | null, scope: string | null, last_ms: number, archived: boolean, 
/**
 * The title or goal holds every term.
 */
in_name: boolean, 
/**
 * The first matching lines, at most three.
 */
matches: Array<ThreadSearchMatch>, 
/**
 * Matching lines in all.
 */
total: number, };

/**
 * `GET /api/agent/threads/search?q=`: threads whose transcript (or title or goal) holds
 * every term, newest activity first.
 */
export type ThreadSearchReply = { query: string, hits: Array<ThreadSearchHit>, 
/**
 * More threads matched than `hits` holds.
 */
truncated: boolean, };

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
 * `GET /api/config/defaults`: the default harness config.
 */
export type ConfigDefaults = { defaultConfig: HarnessConfig, };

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
fork_at?: number, } | { "kind": "tool_call", id: string, name: string, input: unknown, } | { "kind": "tool_result", id: string, content: string, is_error: boolean, } | { "kind": "notice", text: string, } | { "kind": "event", event: AgentEvent, } | { "kind": "reasoning", text: string, } | { "kind": "image", sha256: string, media_type: string, name: string | null, width: number | null, height: number | null, bytes: number, };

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
 * The model's plan (`propose_plan` tool); `null` = none.
 */
proposal: PlanProposal | null, 
/**
 * The `permissions` setting of this server: `auto` (calls that need approval run
 * without asking, except the protected ones) or `ask`.
 */
permissions: string, 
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
running: boolean, 
/**
 * A lead's interrupted `wait_threads` waiting for the user's Resume (#657). Ignore it
 * while `running` (a live wait is saved too).
 */
interruptedWait: InterruptedWaitView | null, 
/**
 * Messages queued on the thread (#781), oldest first: the next one starts when a run
 * ends done. With no run they wait for the user (after a restart, an error, a cancel).
 */
queued: Array<QueuedMessage>, 
/**
 * Parts of the system prompt turned off and files pinned in it (#728).
 */
promptParts: PromptPartsView, 
/**
 * Tool calls per tool and the pack sections they named (#728).
 */
contextUse: ContextUse, };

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
 * The reply of `POST` and `DELETE …/queued`.
 */
export type AgentQueueReply = { 
/**
 * The message started a run at once (the thread had no run and nothing queued):
 * follow it on `GET …/events`.
 */
started: boolean, 
/**
 * The thread's queue now, oldest first.
 */
queued: Array<QueuedMessage>, };

/**
 * Who queues over HTTP; only a lead's `prompt_thread` queues as `lead`.
 */
export type QueueSender = "user" | "cli";

/**
 * `POST /api/agent/threads/{id}/queued`.
 */
export type AgentQueueBody = { text: string, 
/**
 * `cli` for `connor thread prompt --queue`; default `user`.
 */
from?: QueueSender, };

/**
 * `POST /api/agent/threads/{id}/wake`.
 */
export type AgentWakeBody = { 
/**
 * Wake on child done on (`true`) or off.
 */
on: boolean, };

/**
 * One pasted or dropped image: base64 (or a `data:` URL). The type is checked from the
 * bytes; `media_type` is only a hint.
 */
export type ImageBody = { media_type?: string, data: string, name?: string, };

/**
 * `POST /api/agent/threads/{id}/messages`: the text and the images attached to it.
 */
export type AgentSendBody = { text: string, images?: Array<ImageBody>, };

export type AgentDecisionBody = { decision: AgentDecision, 
/**
 * The user's pick for a paused `ask_user` question; when set, it answers the question
 * and `decision` is not used.
 */
answer?: QuestionAnswer, };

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
 * `{"resume_wait": {}}` of `POST /api/agent/threads/{id}/start`: no fields.
 */
export type AgentResumeWaitBody = Record<symbol, never>;

/**
 * `POST /api/agent/threads/{id}/start`: starts a run without waiting for it.
 */
export type AgentStartBody = { "message": AgentSendBody } | { "decision": AgentDecisionBody } | { "command": AgentCommandBody } | { "compact": AgentCompactBody } | { "resume_wait": AgentResumeWaitBody };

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

export type CreateAgentThreadBody = { scope: string, goal?: string, 
/**
 * `false` = run in the main tree. Default: the thread gets its own git worktree and
 * branch (when the repo is a git repo and `CONNOR_WORKTREES` is not `off`).
 */
worktree?: boolean, 
/**
 * `anthropic`, `openai` or `openrouter`; default: the server's provider.
 */
provider?: string, 
/**
 * A model id of the provider; default: the server's model (or the provider's first).
 */
model?: string, 
/**
 * Start from a GitHub issue or pull request (`123`, `#123`, `owner/repo#123` or a
 * URL): its title is the goal (when `goal` is empty), its text a `[context]` note, a
 * pull request's head commit the start of the worktree. Needs the `gh` CLI.
 */
issue?: string, 
/**
 * Make a lead thread (#657): the model may start and follow threads on components
 * (`spawn_thread`, `list_threads`, `read_thread`, `wait_threads`). Only the user sets
 * it, here; nothing changes it later.
 */
orchestrate?: boolean, };

/**
 * `POST /api/schedules/{id}/pause`.
 */
export type PauseScheduleBody = { 
/**
 * `true` pauses, `false` resumes (the next time counts from now).
 */
paused: boolean, };

/**
 * `PUT /api/agent-settings`.
 */
export type AgentSettingsBody = { folder: string, settings: AgentSettings, };

/**
 * One provider (or named API instance) and its models.
 */
export type CatalogProvider = { 
/**
 * `openrouter`, or a named API instance `openrouter:work`.
 */
provider: string, models: Array<CatalogModel>, 
/**
 * When the list was fetched; absent = the curated ids (never fetched).
 */
fetchedMs?: number, 
/**
 * Why the last fetch failed (the list shown is older or curated).
 */
error?: string, };

/**
 * `GET /api/agent/models/catalog`.
 */
export type ModelCatalogReply = { providers: Array<CatalogProvider>, };

/**
 * The agent keys of one `.connor.jsonc`.
 */
export type AgentSettings = { rules?: Array<string>, prompt?: PromptWrapFields, hooks?: Array<HookEntry>, checks?: Array<ComponentCheck>, mcp?: { [key in string]: McpServerConfig }, };

/**
 * One folder above the component whose `.connor.jsonc` sets agent keys.
 */
export type InheritedSettings = { folder: string, settings: AgentSettings, };

/**
 * `GET`/`PUT /api/agent-settings`.
 */
export type AgentSettingsReply = { 
/**
 * The normalized folder (`.` = the repo root).
 */
folder: string, 
/**
 * The folder has a `.connor.jsonc` (only a component can be saved).
 */
component: boolean, 
/**
 * Its own agent keys.
 */
settings: AgentSettings, 
/**
 * The folders above it, root first, that set agent keys; threads scoped here get
 * theirs too.
 */
inherited: Array<InheritedSettings>, };

/**
 * `POST /api/agent/threads/{id}/model`.
 */
export type AgentModelBody = { provider: string, model: string, };

/**
 * `POST /api/agent/threads/{id}/effort`.
 */
export type AgentEffortBody = { 
/**
 * `low`, `medium`, `high`, `xhigh` or `max`.
 */
effort: string, };

/**
 * `PUT /api/agent/threads/{id}/context`: the new pending context; empty removes it.
 */
export type AgentContextBody = { text?: string, };

/**
 * `POST /api/agent/threads/{id}/worktree`.
 */
export type WorktreeAction = "remove";

export type AgentWorktreeBody = { action: WorktreeAction, 
/**
 * Discard uncommitted changes.
 */
force?: boolean, };

export type AgentMessageBody = { text: string, };

export type AgentSummaryBody = { summary: string, };

/**
 * `POST /api/agent/threads/{id}/plan`.
 */
export type AgentPlanBody = { on: boolean, };

/**
 * `POST /api/agent/preview`: what a new thread on `scope` would get (#728).
 */
export type ScopePreviewBody = { scope: string, 
/**
 * The first message, to show it wrapped; empty shows only the system prompt.
 */
text?: string, };

/**
 * `PUT /api/agent/threads/{id}/prompt-parts`: the whole new setting (#728).
 */
export type PromptPartsBody = { 
/**
 * Sources of the parts to leave out (`pack: edges`, `apps/AGENTS.md`, …).
 */
off: Array<string>, 
/**
 * Repo-relative files pinned into the system prompt, in order. A file pinned already
 * keeps the text it had when pinned.
 */
pins: Array<string>, };

/**
 * The user's changes to the thread's system prompt (#728).
 */
export type PromptPartsView = { off: Array<string>, pins: Array<string>, };

/**
 * `POST /api/agent/threads/{id}/goal`.
 */
export type AgentGoalBody = { goal: string, };

/**
 * `POST /api/agent/threads/{id}/title`; empty or `-` removes the title.
 */
export type AgentTitleBody = { title: string, };

/**
 * `POST /api/agent/threads/{id}/review`.
 */
export type AgentReviewBody = { 
/**
 * A git rev to diff against; default: the worktree's base commit.
 */
base?: string, };

/**
 * `POST /api/agent/threads/{id}/run/{name}`.
 */
export type RunActionCommand = "start" | "stop";

export type RunActionBody = { action: RunActionCommand, };

/**
 * `DELETE /api/agent/threads/{id}/grants`.
 */
export type RevokeGrantBody = { kind: GrantKind, 
/**
 * The grant's `value` from the list.
 */
value: string, };

/**
 * `PUT /api/agent/permissions`. A field that is absent keeps its saved value.
 */
export type PermissionsBody = { 
/**
 * `auto` or `ask`.
 */
mode?: string, 
/**
 * The whole list, first match wins; it replaces the saved list.
 */
rules?: Array<CommandRule>, };

/**
 * `POST /api/agent/threads/{id}/apply`: the confirmed preview.
 */
export type ApplyBody = { method: ApplyMethod, 
/**
 * `tip` of the preview.
 */
tip: string, 
/**
 * `target` of the preview.
 */
target: string, 
/**
 * Remove the worktree folder after the apply (the branch stays).
 */
removeWorktree?: boolean, };

export type CommandExpandBody = { thread?: string, name: string, 
/**
 * The text after `/name`.
 */
args?: string, };

/**
 * `POST /api/agent/providers/{provider}/key`. The key is never sent back.
 */
export type ProviderKeyBody = { key: string, };

/**
 * `POST /api/agent/threads/{id}/archive`.
 */
export type ArchiveBody = { archived: boolean, };

/**
 * `POST /api/agent/threads/{id}/delete`.
 */
export type DeleteBody = { force?: boolean, };

export type InitBody = { 
/**
 * The thread whose scope and model to use; without one, the repo root and the
 * server model.
 */
thread?: string, 
/**
 * A component folder; absent = the component that holds the scope.
 */
component?: string, };

/**
 * `POST /api/agent/queues/open`.
 */
export type OpenQueueBody = { scope: string, title?: string, goal?: string, };

/**
 * `POST /api/agent/threads/{id}/queue/items`.
 */
export type QueueItemsBody = { request: string, config?: HarnessConfig, };

/**
 * `POST /api/agent/threads/{id}/queue/stage`; absent fields stay as they are.
 */
export type QueueStageBody = { itemId: string, answer?: string, comment?: string, activeItemIndex?: number, };

/**
 * `POST /api/agent/threads/{id}/queue/reopen`.
 */
export type QueueItemBody = { itemId: string, };

/**
 * `POST /api/agent/threads/{id}/queue/split`.
 */
export type QueueSplitBody = { itemId: string, question?: string, config?: HarnessConfig, };

/**
 * `POST /api/agent/threads/{id}/queue/submit`; the body is optional.
 */
export type QueueSubmitBody = { 
/**
 * Targets outside the scope the user allowed once.
 */
allowTargets?: Array<string>, 
/**
 * The statements the user accepted from `confirm`; absent asks first, empty submits
 * without writing any.
 */
statements?: Array<string>, };

/**
 * `POST /api/agent/threads/{id}/queue/widen`.
 */
export type QueueWidenBody = { 
/**
 * A target from a blocked submit: the thread's scope is widened to cover its folder.
 */
target: string, };

export type GenerateBody = { goal: string, scopeFolder?: string, config?: HarnessConfig, };

export type ExpandNodePayload = { title: string, oneLiner: string, paragraph: string, spec?: Array<string>, folder?: string, };

export type ExpandBody = { goal?: string, config?: HarnessConfig, node: ExpandNodePayload, };

export type FileSaveBody = { path: string, text: string, 
/**
 * SHA from the preview the edit started from.
 */
sha: string, };

export type ProposeEdgesBody = { folder: string, };

export type DecideInferredBody = { 
/**
 * Source component folder.
 */
folder: string, 
/**
 * Target component folder.
 */
to: string, evidence: string, approve: boolean, };

export type ReviseBody = { goal?: string, config?: HarnessConfig, node: ExpandNodePayload, comments: Array<string>, };

export type RefreshBody = { 
/**
 * Component folders to refresh. Absent = every stale component.
 */
components?: Array<string>, 
/**
 * The model to ask (an API provider or a CLI instance `cli:<id>`). Absent = the
 * server's default model.
 */
model?: ModelOverride, };

export type ApproveFactsBody = { component: string, };

/**
 * `POST /api/graph/statements`: the user accepts statements a model proposed.
 */
export type AcceptStatementsBody = { folder: string, statements: Array<string>, 
/**
 * The accepted new `purpose`, if the proposal had one.
 */
purpose?: string, };

/**
 * `POST /api/spec/propose` and `POST /api/spec/apply`.
 */
export type SpecEditBody = { 
/**
 * The component folder whose `.connor.md` changes.
 */
component: string, edits: Array<SpecEdit>, 
/**
 * Apply only: the `base` of the reviewed proposal (the file's SHA-256 then).
 */
base?: string, };

export type AgentRunResponse = { events: Array<AgentEvent>, thread: AgentThreadView, } & ({ "end": "done", stop: StopReason, } | { "end": "paused", approval: Approval, } | { "end": "step_limit" } | { "end": "blocked", reason: string, } | { "end": "cancelled" });

/**
 * The last `GET …/events` message (event `end`): the run's result without its events
 * (the stream sent them), `{"idle": true}` when no run is in progress, or a failure.
 */
export type AgentRunEnded = AgentRunResponse | { idle: boolean, } | AgentRunFailed;
