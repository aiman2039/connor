// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

import type { CliQuota, CostEstimate, PriceRow, RateLimit, StopReason, Usage } from './generated-llm';
import type { HookEvent, PromptWrapFields } from './generated-scope';

/**
 * Something only the user can allow.
 */
export type Approval = { "kind": "write", path: string, reason: string, } | { "kind": "command", argv: Array<string>, } | { "kind": "unsandboxed", argv: Array<string>, output: string, } | { "kind": "mcp", server: string, tool: string, input: unknown, } | { "kind": "turn_gate", 
/**
 * New findings in the touched components, or why the gate could not verify.
 */
reason: string, } | { "kind": "question", question: string, choices: Array<QuestionChoice>, 
/**
 * The user may add a note to the pick.
 */
allow_note: boolean, };

/**
 * One answer the user can pick.
 */
export type QuestionChoice = { label: string, 
/**
 * One line on what the choice means.
 */
detail?: string, };

/**
 * The user's pick: the 0-based choice, and a note when the question allows one.
 */
export type QuestionAnswer = { choice: number, note?: string, };

export type TodoStatus = "pending" | "in_progress" | "done";

export type TodoItem = { text: string, status: TodoStatus, };

/**
 * What a step does to its files.
 */
export type PlanStepKind = "edit" | "create" | "delete";

/**
 * An arrow between two steps (1-based) with a note: a loop back (`4 → 2: repeat until
 * the tests pass`) or a jump ahead. Steps still run in order; an arrow says when to go
 * elsewhere.
 */
export type PlanLink = { from: number, to: number, 
/**
 * When or why to follow the arrow; may be empty.
 */
note: string, };

/**
 * Where the user put a step's card on the plan canvas (canvas pixels).
 */
export type PlanPos = { x: number, y: number, };

/**
 * What approving the plan passes to the agent (`GET …/proposal/preview`).
 */
export type PlanPreview = { 
/**
 * The plan as the agent reads it, one line each.
 */
plan: Array<string>, 
/**
 * The note the approval message starts with: the plan again, when the user changed it
 * since the agent last saw it; `null` when the agent already has it.
 */
note: string | null, };

export type PlanStep = { text: string, 
/**
 * Repo-relative files the step touches.
 */
files: Array<string>, kind: PlanStepKind, 
/**
 * The card's place on the plan canvas; none = laid out automatically. Only the UI
 * sets it; the model never sees it.
 */
pos?: PlanPos, 
/**
 * The earlier steps (1-based) this one waits for; none = the step before it (plain
 * order), empty = it starts at once. Steps that do not wait on each other may run in
 * parallel.
 */
after?: Array<number>, };

/**
 * The plan of the thread: the model's (`propose_plan` tool; each call replaces it) or
 * the user's (written or changed in the UI).
 */
export type PlanProposal = { title: string, steps: Array<PlanStep>, 
/**
 * How to verify the result; may be empty.
 */
verify: string, 
/**
 * Arrows between steps (loops, jumps); none by default.
 */
links?: Array<PlanLink>, 
/**
 * The user wrote or changed the plan and the agent has not been told yet: the next
 * message carries it. Never set from a `propose_plan` call.
 */
edited_by_user?: boolean, };

export type ThreadStatus = { threadId: string, goal: string, scope: string, provider: string, model: string, 
/**
 * The effort the thread runs with; `None` when the provider has no effort setting.
 */
effort: string | null, 
/**
 * `true` when the thread chose its effort (`/effort`); `false` = the default.
 */
effortSet: boolean, 
/**
 * The variable to set when the provider has no key; `None` = the key is set.
 */
missingKey: string | null, worktree: StatusWorktree | null, 
/**
 * Tokens the last model call used (input incl. cache + output).
 */
contextTokens: number, 
/**
 * Every model call of the thread, summed.
 */
usage: Usage, 
/**
 * The estimated cost of `usage` (price table and its date in `cost.price_source`).
 */
cost: CostEstimate, 
/**
 * Compaction starts above this many context tokens; `0` = never automatically.
 */
compactAtTokens: number, 
/**
 * `seatbelt`, `bubblewrap` or `none`.
 */
sandbox: string, mcp: Array<McpServerState>, 
/**
 * Whether the turn-end gate runs in the thread's root, and why not.
 */
turnGate: TurnGateView, 
/**
 * Problems found while reading the status (e.g. a `.connor.jsonc` that cannot be read).
 */
notes: Array<string>, 
/**
 * The run phase as last saved, and the transition that led to it.
 */
run: RunPhaseView, };

/**
 * One provider instance and model.
 */
export type InstanceUsage = { 
/**
 * `anthropic`, `openai`, `openrouter`, or `cli:<id>`.
 */
instance: string, model: string, threads: number, 
/**
 * Summed tokens; `None` = the instance reports no token counts (n/a).
 */
usage: Usage | null, cost: CostEstimate, 
/**
 * A CLI instance's last reported quota windows (#669); `None` for an API instance.
 */
quota?: CliQuota, };

/**
 * Usage per instance, most expensive first, with the price table it used.
 */
export type UsageReport = { 
/**
 * The day of the built-in prices.
 */
pricesAsOf: string, instances: Array<InstanceUsage>, 
/**
 * The sum of the estimates that have a price, in millionths of a US dollar.
 */
totalMicroUsd: number, 
/**
 * Threads with tokens but no estimate (a CLI instance, or a model without a price).
 */
unpricedThreads: number, prices: Array<PriceRow>, };

/**
 * Where a thread stands (its attention state), for thread lists.
 */
export type ThreadRunStatus = "working" | "blocked" | "idle" | "done" | "error";

/**
 * One thread's attention state (`GET /api/agent/attention`, `thread.attention_changed`).
 */
export type ThreadAttention = { id: string, status: ThreadRunStatus, 
/**
 * The title, else the goal, else the first message; `None` = an empty thread.
 */
label: string | null, 
/**
 * The thread this one was forked or delegated from.
 */
parent: string | null, 
/**
 * Last activity, in ms.
 */
last_ms: number, 
/**
 * The rate limit the last run stopped on, while it holds: when it resets.
 */
rate_limit?: RateLimit, 
/**
 * A `working` run with no event for this many seconds (see [`STALL_AFTER`]).
 */
stalled_secs?: number, };

/**
 * `GET /api/agent/attention`: the threads that are not idle, blocked first, and the
 * count per state. Archived threads are left out.
 */
export type AttentionReport = { threads: Array<ThreadAttention>, blocked: number, error: number, done: number, working: number, 
/**
 * The `working` threads that are stalled (counted in `working` too).
 */
stalled: number, };

export type StatusWorktree = { 
/**
 * Repo-relative folder.
 */
path: string, branch: string, };

/**
 * The phase of a thread's run for the frontends: the thread status and the run stream.
 */
export type RunPhaseView = { 
/**
 * The `enum` endpoint of the spec machine the phase belongs to ([`RUN_PHASE_ENUM`]).
 */
machine: string, phase: RunPhase, 
/**
 * The transition that led to `phase`; `None` before the first one.
 */
last: RunTransition | null, };

/**
 * One taken transition, as the thread log keeps it.
 */
export type RunTransition = { from: RunPhase, event: RunEvent, to: RunPhase, };

/**
 * Where a run is. At rest a thread is `Idle` (nothing pending) or `Paused`.
 */
export type RunPhase = "idle" | "calling_model" | "running_tools" | "paused" | "ended";

/**
 * What moves a run from one phase to another.
 */
export type RunEvent = "send" | "command" | "hook_block" | "tool_use" | "end_turn" | "turn_end_block" | "model_error" | "cancel" | "step_limit" | "results" | "needs_approval" | "decision" | "command_done" | "gate_override" | "interrupted" | "resume_wait";

/**
 * The gate state in the health and status replies: `turnGate: { on, reason }`.
 */
export type TurnGateView = { on: boolean, 
/**
 * Why the gate is off; `None` when it is on.
 */
reason: string | null, };

/**
 * One configured MCP server of a thread.
 */
export type McpServerState = { name: string, 
/**
 * Program and arguments from `.connor.jsonc`.
 */
command: Array<string>, 
/**
 * The `tools` allowlist from `.connor.jsonc`; `None` = all tools.
 */
allowed?: Array<string>, } & ({ "state": "running", 
/**
 * The tools it gives to the model (after the `tools` allowlist).
 */
tools: Array<string>, } | { "state": "starting" } | { "state": "stopped" } | { "state": "failed", 
/**
 * Why: the start error with the end of its stderr.
 */
error: string, });

/**
 * Whether a configured MCP server runs for a thread.
 */
export type McpState = { "state": "running", 
/**
 * The tools it gives to the model (after the `tools` allowlist).
 */
tools: Array<string>, } | { "state": "starting" } | { "state": "stopped" } | { "state": "failed", 
/**
 * Why: the start error with the end of its stderr.
 */
error: string, };

/**
 * Where a request stands, with the facts only that state has. On disk the fields sit
 * beside `status`; files written before `at_ms` existed load with `at_ms` = 0.
 */
export type RequestState = { "status": "open" } | { "status": "accepted", 
/**
 * The thread opened from the request.
 */
thread_id: string, at_ms: number, } | { "status": "dismissed", at_ms: number, };

export type ChangeRequest = { id: string, created_ms: number, 
/**
 * The thread that filed the request.
 */
from_thread: string, 
/**
 * That thread's scope when it filed the request.
 */
from_scope: string, 
/**
 * Repo-relative component folder (it has a `.connor.jsonc`).
 */
component: string, title: string, details: string, } & ({ "status": "open" } | { "status": "accepted", 
/**
 * The thread opened from the request.
 */
thread_id: string, at_ms: number, } | { "status": "dismissed", at_ms: number, });

/**
 * What a thread changed against its base commit.
 */
export type WorktreeDiff = { branch: string, base: string, 
/**
 * Repo-relative paths: committed, uncommitted and untracked changes.
 */
files: Array<string>, 
/**
 * Unified diff text.
 */
diff: string, 
/**
 * The diff was cut at the size limit.
 */
truncated: boolean, 
/**
 * Files with uncommitted changes in the worktree (untracked files count).
 */
uncommitted: number, };

/**
 * How the thread branch comes into the main checkout's branch.
 */
export type ApplyMethod = "fast-forward" | "merge" | "cherry-pick";

/**
 * One commit the apply brings in.
 */
export type ApplyCommit = { id: string, 
/**
 * The first line of the message.
 */
summary: string, };

/**
 * What "Apply to main checkout" will do now. Nothing is written to make it.
 */
export type ApplyPreview = { 
/**
 * The thread branch, `connor/<id>`.
 */
branch: string, 
/**
 * The commit of the thread branch that would be applied; the confirm repeats it.
 */
tip: string, 
/**
 * The branch checked out in the main checkout; `None` = detached HEAD.
 */
targetBranch: string | null, 
/**
 * The main checkout's HEAD commit; the confirm repeats it.
 */
target: string, 
/**
 * The method asked for, else the default (fast-forward when it can, else merge).
 */
method: ApplyMethod, 
/**
 * The methods that can apply this branch now.
 */
methods: Array<ApplyMethod>, 
/**
 * Commits on the thread branch that the main branch does not have, oldest first.
 */
commits: Array<ApplyCommit>, 
/**
 * Files those commits change, repo-relative, sorted.
 */
files: Array<string>, 
/**
 * Files predicted to conflict (merge only); empty when none or not known.
 */
conflicts: Array<string>, 
/**
 * `false` when conflicts could not be predicted (cherry-pick); a conflict then aborts.
 */
conflictsKnown: boolean, 
/**
 * Uncommitted files in the thread's worktree: they are not applied.
 */
uncommitted: number, 
/**
 * Why the apply is refused now; empty = it can be confirmed.
 */
blockers: Array<string>, 
/**
 * One line: what will happen.
 */
summary: string, };

/**
 * What a confirmed apply did.
 */
export type ApplyOutcome = { method: ApplyMethod, 
/**
 * The main branch that got the commits.
 */
targetBranch: string, 
/**
 * The main checkout's new HEAD.
 */
head: string, 
/**
 * Commits brought in.
 */
commits: number, 
/**
 * The worktree folder was removed (asked for, and it had no uncommitted changes).
 */
removed: boolean, 
/**
 * One line for the user.
 */
notice: string, };

/**
 * A GitHub issue or pull request.
 */
export type ForgeLink = { 
/**
 * `owner/repo`, or `{owner}/{repo}` for the repo of the checkout (gh fills it in).
 */
repo: string, number: number, title: string, url: string, 
/**
 * Pull request only: the branch on GitHub that the thread pushes to.
 */
headRef?: string | null, };

/**
 * What a thread is linked to on GitHub.
 */
export type ThreadForge = { 
/**
 * The issue the thread started from.
 */
issue?: ForgeLink | null, 
/**
 * The thread's pull request: the one it started from or the one it opened.
 */
pr?: ForgeLink | null, };

export type OutcomeKind = "started" | "skipped" | "failed";

/**
 * A thread a schedule started.
 */
export type ScheduledRun = { thread: string, at_ms: number, };

/**
 * What one due time did.
 */
export type ScheduleOutcome = { at_ms: number, kind: OutcomeKind, 
/**
 * Why it was skipped or failed; empty when it started.
 */
detail: string, 
/**
 * The thread it started.
 */
thread?: string, };

/**
 * One schedule, as saved and as the API shows it.
 */
export type Schedule = { 
/**
 * 8 hex characters, made when the schedule is added.
 */
id: string, 
/**
 * Unique among the schedules; the goal of each thread it starts.
 */
name: string, 
/**
 * The folder (repo-relative) each run's thread is scoped to.
 */
scope: string, 
/**
 * The first message of each run's thread.
 */
prompt: string, 
/**
 * `None` = the server's default provider.
 */
provider?: string, 
/**
 * `None` = the provider's default model.
 */
model?: string, 
/**
 * `every 30m`, `daily 09:00` or `weekly mon 09:00` (local time).
 */
timer: string, 
/**
 * A paused schedule does not run; resuming counts the next time from then.
 */
paused: boolean, created_ms: number, 
/**
 * When it next comes due, in ms.
 */
next_ms: number, 
/**
 * The threads it started: the last 24 hours, and at least the newest few.
 */
runs: Array<ScheduledRun>, 
/**
 * What the last due time did.
 */
last?: ScheduleOutcome, 
/**
 * Due times skipped because `connor serve` was not running.
 */
missed: number, };

/**
 * What the user gives to add or replace a schedule (`POST`/`PUT /api/schedules`, the
 * CLI and the TUI).
 */
export type ScheduleInput = { name: string, scope: string, prompt: string, provider?: string, model?: string, timer: string, };

/**
 * A drafted pull request; the user edits it and confirms before anything is pushed.
 */
export type PrDraft = { title: string, body: string, 
/**
 * The branch on GitHub to push to.
 */
branch: string, 
/**
 * The branch the pull request goes into.
 */
base: string, 
/**
 * Files with uncommitted changes in the worktree; creating needs `commit`.
 */
uncommitted: number, 
/**
 * Commits on the thread's branch since it started.
 */
commits: Array<string>, files: Array<string>, 
/**
 * The thread has a pull request already: confirming only pushes to it.
 */
existing: ForgeLink | null, };

/**
 * One check run of the pull request's head commit.
 */
export type PrCheck = { id: number, name: string, 
/**
 * `queued`, `in_progress` or `completed`.
 */
status: string, 
/**
 * When completed: `success`, `failure`, `neutral`, `cancelled`, `skipped`,
 * `timed_out` or `action_required`.
 */
conclusion: string | null, url: string | null, 
/**
 * Completed with `failure`, `timed_out`, `cancelled` or `action_required`.
 */
failed: boolean, };

/**
 * A review comment thread whose last word is not the author's: it waits for an answer.
 */
export type PrComment = { id: number, author: string, path: string | null, line: number | null, 
/**
 * The first comment of the thread.
 */
body: string, 
/**
 * Later comments in the thread.
 */
replies: number, url: string, };

/**
 * The checks panel of a thread with a pull request.
 */
export type PrPanel = { pr: ForgeLink, 
/**
 * `open`, `closed` or `merged`.
 */
state: string, draft: boolean, checks: Array<PrCheck>, comments: Array<PrComment>, 
/**
 * What stops a merge: failed checks, comments waiting for an answer, open todos,
 * merge conflicts.
 */
blockers: Array<string>, };

/**
 * Where a run action is.
 */
export type RunActionState = "idle" | "running" | "stopping" | "exited" | "failed" | "stopped";

/**
 * One `scripts.run.<name>` action of a worktree.
 */
export type RunActionView = { name: string, 
/**
 * The command as written in `.connor.jsonc`.
 */
command: string, state: RunActionState, 
/**
 * Exit code after it ended; `None` while it runs or after a signal.
 */
exitCode: number | null, 
/**
 * The last 64 KB of stdout and stderr, in the order they came.
 */
output: string, };

/**
 * One part of the system prompt and its estimated size (context receipt).
 */
export type ContextItem = { 
/**
 * `instructions`, a rule file label (e.g. `apps/cli/AGENTS.md`), `goal`, or `summary`.
 */
source: string, 
/**
 * Estimated tokens (characters / 4, rounded up).
 */
tokens: number, 
/**
 * True for rule files, which count against the rules budget.
 */
rule: boolean, 
/**
 * True for a section of the scope context pack (`pack: spec`, `pack: edges`, …).
 */
pack: boolean, 
/**
 * True for a file the user pinned into this thread's prompt (`pin: <path>`).
 */
pin: boolean, 
/**
 * True when the user turned this part off for the thread: it is not in the prompt,
 * and `tokens` is what it would cost.
 */
off: boolean, };

/**
 * A folder's prompt wrap, for the preview.
 */
export type WrapSource = { folder: string, prompt: PromptWrapFields, };

/**
 * What the hooks for one event decided: the first block wins; contexts accumulate.
 * See [`AgentRunner::preview`].
 */
export type PromptPreview = { 
/**
 * The user message as it would be sent (prefix + text + suffix).
 */
userMessage: string, system: string, items: Array<ContextItem>, totalTokens: number, 
/**
 * Each `.connor.jsonc` on the scope chain that sets a prompt wrap, root first.
 */
wraps: Array<WrapSource>, 
/**
 * `user_prompt_submit` hooks that run on send and may block or add context.
 */
promptHooks: Array<string>, 
/**
 * The scope context pack in the system prompt (#724); empty when the repo has no
 * component.
 */
pack: string, 
/**
 * The tool definitions sent with every call: the built-in tools, and the lead tools
 * on a lead thread. MCP tools are added once their servers start, so they are not
 * listed here.
 */
tools: Array<ToolView>, 
/**
 * Their estimated size; not part of `total_tokens` (the system prompt).
 */
toolsTokens: number, };

/**
 * One tool definition as the model gets it.
 */
export type ToolView = { name: string, description: string, inputSchema: unknown, tokens: number, };

/**
 * Result of one check command.
 */
export type CheckRun = { component: string, command: string, ok: boolean, 
/**
 * Tail of stdout + stderr; empty when the check passed.
 */
output: string, };

/**
 * Where a delegated child thread is.
 */
export type DelegationStatus = "started" | "paused" | "done" | "failed";

/**
 * What the child thread of a running `delegate` call does now, for the caller's stream.
 * For display only: it is not saved, and the caller's model never gets it.
 */
export type ChildProgress = { 
/**
 * Model calls of the child's run so far (this `delegate` call or its resume).
 */
steps: number, phase: RunPhase, 
/**
 * The tool the child runs now.
 */
tool: string | null, 
/**
 * Finished items and all items of the child's todo list (0 of 0: no list).
 */
todos_done: number, todos_total: number, };

/**
 * Progress of a run, shaped like ACP `session/update` so an ACP frontend can map it 1:1.
 */
export type AgentEvent = { "type": "message", text: string, } | { "type": "message_delta", text: string, } | { "type": "reasoning_delta", text: string, } | { "type": "stream_reset" } | { "type": "tool_call", id: string, name: string, input: unknown, } | { "type": "tool_result", id: string, content: string, is_error: boolean, } | { "type": "permission_request", tool_call_id: string, approval: Approval, 
/**
 * The delegated thread that asks (the call is the parent's `delegate` call).
 */
child_thread?: string, } | { "type": "delegated", tool_call_id: string, child_thread: string, component: string, status: DelegationStatus, } | { "type": "delegate_progress", tool_call_id: string, child_thread: string, component: string, progress: ChildProgress, } | { "type": "threads_waiting", tool_call_id: string, threads: number, } | { "type": "scope_changed", scope: string, } | { "type": "context", items: Array<ContextItem>, total_tokens: number, } | { "type": "compacted", summary: string, removed_messages: number, 
/**
 * Estimated tokens of the summary and the history before and after.
 */
tokens_before: number, tokens_after: number, } | { "type": "pruned", results: number, chars_before: number, chars_after: number, } | { "type": "hook", event: HookEvent, command: string, outcome: string, text: string | null, } | { "type": "notice", text: string, } | { "type": "check", run: CheckRun, } | { "type": "todo", items: Array<TodoItem>, } | { "type": "proposal", proposal: PlanProposal | null, } | { "type": "usage", usage: Usage, } | { "type": "done", stop: StopReason, } | { "type": "step_limit", steps: number, } | { "type": "phase" } & RunPhaseView;

/**
 * A mention that was not attached, and why.
 */
export type MentionSkip = { path: string, 
/**
 * `not found`, `a folder`, `outside the repo`, `binary`, `too large`, or a read error.
 */
reason: string, };

/**
 * Who queued a message.
 */
export type QueuedFrom = "user" | "cli" | "lead" | "wake";

/**
 * A message that waits for the thread's current run to end.
 */
export type QueuedMessage = { 
/**
 * Unique in the thread's queue; `DELETE …/queued/{id}` drops it.
 */
id: number, text: string, from: QueuedFrom, 
/**
 * The lead thread, when `from` is `lead`.
 */
lead?: string, 
/**
 * The lead's `prompt_thread` call: a replayed call does not queue twice, and the
 * child's `prompted_by_call` gets it when the message starts.
 */
call?: string, queued_ms: number, };

/**
 * The user's answer to a permission request (ACP: allow once / allow always / reject).
 */
export type AgentDecision = "allow_once" | "allow_always" | "deny";

/**
 * Counts per thread, saved in the thread record.
 */
export type ContextUse = { 
/**
 * Tool calls per tool name.
 */
tools?: { [key in string]: number }, 
/**
 * Per pack section: the tool calls that named something the section lists.
 */
pack?: { [key in string]: number }, };

export type GrantKind = "path" | "command" | "unsandboxed" | "mcp";

/**
 * What a matching rule does.
 */
export type RuleAction = "allow" | "ask" | "deny";

/**
 * One command rule.
 */
export type CommandRule = { 
/**
 * The argv prefix as words, such as `git push`.
 */
match: string, action: RuleAction, };

/**
 * Where the mode comes from.
 */
export type ModeSource = "managed" | "env" | "file" | "settings" | "default";

/**
 * `GET /api/agent/permissions`.
 */
export type PermissionsView = { 
/**
 * `auto` or `ask`: the mode in force.
 */
mode: string, modeSource: ModeSource, 
/**
 * The file or variable the mode comes from.
 */
modeDetail: string, 
/**
 * Why a change to the mode here does not apply; `null` = it applies.
 */
modeOverridden: string | null, rules: Array<CommandRule>, 
/**
 * Built-in rules: commands that ask whatever the default is (package installs),
 * unless one of `rules` matches first.
 */
builtinAsk: Array<string>, 
/**
 * The permissions file.
 */
file: string, 
/**
 * Why the file could not be read (every command asks until it is fixed).
 */
error: string | null, };

/**
 * Where a thread works. Stored in the thread header.
 */
export type ThreadWorktree = { 
/**
 * Repo-relative path, `.connor-state/worktrees/<id>`.
 */
path: string, 
/**
 * `connor/<id>`.
 */
branch: string, 
/**
 * The commit the branch started from.
 */
base: string, };

/**
 * Facts about a thread, written first. A later header record (a model, goal or title
 * change) replaces it.
 */
export type ThreadHeader = { id: string, 
/**
 * Re-sent to the model every turn (`/goal` changes it from the next model call).
 */
goal: string, 
/**
 * A name for thread lists, separate from the goal (`/rename`). `None` = lists show
 * the goal, else the first message.
 */
title?: string, provider: string, model: string, 
/**
 * Reasoning effort for this thread (`low` … `max`); `None` = the default
 * (`CONNOR_EFFORT` / `--effort`). Only Anthropic uses it.
 */
effort?: string, created_ms: number, 
/**
 * The thread's own git worktree and branch. `None` (old threads, non-git repos,
 * worktrees off) = the thread runs in the main tree.
 */
worktree?: ThreadWorktree, 
/**
 * Hidden from thread lists (`/archive`); `/archive off` shows it again. The log and
 * the worktree stay.
 */
archived?: boolean, 
/**
 * A lead thread (#657): the model gets `spawn_thread`, `list_threads`, `read_thread`
 * and `wait_threads` (in `connor serve` and `connor tui`). Only the user sets it, when the thread
 * is made (`POST /api/agent/threads {"orchestrate": true}`,
 * `connor thread new --orchestrate`); no tool, repo file or setting changes it.
 */
orchestrate?: boolean, 
/**
 * Wake on child done (#780): when one of this lead's spawned children ends (done,
 * error or stopped), Connor starts a lead run with a note on it (`LeadWake`). Off by
 * default; only the user sets it (`POST …/wake`, `/wake`), never a tool.
 */
wake_on_child_done?: boolean, 
/**
 * The lead's last `prompt_thread` call that ran this spawned child (#657): a
 * replayed call (after a restart) does not send the prompt twice.
 */
prompted_by_call?: string, parent?: string, 
/**
 * The parent's `delegate` tool call that started this thread.
 */
delegated_by_call?: string, 
/**
 * The lead's `spawn_thread` tool call that started this thread (#657).
 */
spawned_by_call?: string, };

/**
 * A thread list row: the newest header plus facts read from the log.
 */
export type AgentThreadHeader = { 
/**
 * The first user message, on one line, cut to 80 characters. `None` = no message.
 */
preview?: string, 
/**
 * The agent's newest text reply, on one line, cut to 80 characters. `None` = none yet.
 */
last_reply?: string, 
/**
 * Last activity (the newest save), in ms. Old logs use the file time.
 */
last_ms: number, 
/**
 * The scope at the newest save; `None` = the log has no state record.
 */
scope?: string, 
/**
 * Where the thread stands. `summaries()` gives `blocked`, `error`, `done` or `idle`; a
 * frontend that knows of a run in progress sets `working`.
 */
status: ThreadRunStatus, 
/**
 * Tokens of every model call of the thread, summed (zero for a CLI instance, which
 * reports none: see `cost.tokens_reported`).
 */
usage: Usage, 
/**
 * The estimated cost of `usage` at the thread's current model.
 */
cost: CostEstimate, 
/**
 * The rate limit the last run stopped on, while it still holds.
 */
rate_limit?: RateLimit, 
/**
 * Seconds a `working` run has gone without an event, once past the stall limit
 * (`RunHeartbeat`). Set by the frontend that runs it, like `working`.
 */
stalled_secs?: number, 
/**
 * A lead whose run stopped inside `wait_threads` (a restart of `connor serve`, #657):
 * the saved wait waits for the user's Resume. A frontend with the run live clears it.
 */
interrupted_wait?: boolean, 
/**
 * The name of the schedule that started this thread (#784); `None` = the user did.
 * Set by the frontend from the schedules file, like `stalled_secs`.
 */
scheduled?: string, id: string, 
/**
 * Re-sent to the model every turn (`/goal` changes it from the next model call).
 */
goal: string, 
/**
 * A name for thread lists, separate from the goal (`/rename`). `None` = lists show
 * the goal, else the first message.
 */
title?: string, provider: string, model: string, 
/**
 * Reasoning effort for this thread (`low` … `max`); `None` = the default
 * (`CONNOR_EFFORT` / `--effort`). Only Anthropic uses it.
 */
effort?: string, created_ms: number, 
/**
 * The thread's own git worktree and branch. `None` (old threads, non-git repos,
 * worktrees off) = the thread runs in the main tree.
 */
worktree?: ThreadWorktree, 
/**
 * Hidden from thread lists (`/archive`); `/archive off` shows it again. The log and
 * the worktree stay.
 */
archived?: boolean, 
/**
 * A lead thread (#657): the model gets `spawn_thread`, `list_threads`, `read_thread`
 * and `wait_threads` (in `connor serve` and `connor tui`). Only the user sets it, when the thread
 * is made (`POST /api/agent/threads {"orchestrate": true}`,
 * `connor thread new --orchestrate`); no tool, repo file or setting changes it.
 */
orchestrate?: boolean, 
/**
 * Wake on child done (#780): when one of this lead's spawned children ends (done,
 * error or stopped), Connor starts a lead run with a note on it (`LeadWake`). Off by
 * default; only the user sets it (`POST …/wake`, `/wake`), never a tool.
 */
wake_on_child_done?: boolean, 
/**
 * The lead's last `prompt_thread` call that ran this spawned child (#657): a
 * replayed call (after a restart) does not send the prompt twice.
 */
prompted_by_call?: string, parent?: string, 
/**
 * The parent's `delegate` tool call that started this thread.
 */
delegated_by_call?: string, 
/**
 * The lead's `spawn_thread` tool call that started this thread (#657).
 */
spawned_by_call?: string, };
