export interface ToggleDef {
  id: string;
  label: string;
  desc: string;
  prompt: string;
  defaultOn: boolean;
}

export const RULES: ToggleDef[] = [
  { id: 'one-by-one', label: 'One-by-one / bisect review', desc: 'Presents items one at a time in a staged queue until you submit all.', prompt: 'Break decisions and plans into discrete items for one-by-one review. Never dump bulk lists without structured items.', defaultOn: true },
  { id: 'brief', label: 'Brief & concise first', desc: 'One-liner first. Paragraph/spec only on expand.', prompt: 'Respond brief-first: one-liner, then paragraph, then spec only on demand. Never dump a long plan.', defaultOn: true },
  { id: 'reuse', label: 'Check existing packages first', desc: 'Adds a reuse-check node before building anything new.', prompt: 'Before building, check for a well-established existing package/library and prefer it over building from scratch.', defaultOn: true },
  { id: 'no-deps', label: 'No new deps without asking', desc: 'Flags dependency decisions for approval.', prompt: 'Do not add a new dependency without flagging it for human approval.', defaultOn: true },
  { id: 'small-steps', label: 'Smallest verifiable step', desc: 'Each node must be independently checkable.', prompt: 'Break work into the smallest independently verifiable steps.', defaultOn: false },
];

export const SKILLS: ToggleDef[] = [
  { id: 'archify', label: 'archify / evidence graph', desc: 'Keep the folder graph as truth; inferred edges must cite file:line.', prompt: 'SKILL archify: express the plan and architecture as a folder-scoped graph; every inferred edge must cite file:line evidence.', defaultOn: true },
  { id: 'pkg-search', label: 'package-search', desc: 'Search npm/crates/PyPI before writing code.', prompt: 'SKILL package-search: search package registries before implementing anything from scratch.', defaultOn: true },
  { id: 'security', label: 'security-audit', desc: 'Adds a risk review node.', prompt: 'SKILL security-audit: include a risk/threat review node ranked by severity.', defaultOn: false },
];

export const HOOKS: ToggleDef[] = [
  { id: 'write-scope', label: 'write-scope: gate out-of-scope writes', desc: 'Free reads anywhere; writes outside the scoped folder pause for approval.', prompt: 'HOOK write-scope: you may read any file in the repo, but writes outside the active scope folder require explicit user approval.', defaultOn: true },
  { id: 'pre-install', label: 'pre-install: require reuse check', desc: 'Blocks install until the reuse node is approved.', prompt: 'HOOK pre-install: no package install until a reuse-check node exists and is approved.', defaultOn: true },
  { id: 'post-gen', label: 'post-generation: enforce depth <= 2', desc: 'Server validates output depth (one-liner/paragraph/spec).', prompt: 'HOOK post-generation: output depth must not exceed spec level (one-liner/paragraph/spec).', defaultOn: true },
  { id: 'on-comment', label: 'on-comment: mark downstream stale', desc: 'Commenting flags downstream nodes for review.', prompt: 'HOOK on-comment: when a node is revised from a comment, flag its downstream nodes as stale.', defaultOn: true },
];

export interface HarnessConfig {
  rules: string[];
  skills: string[];
  hooks: string[];
  source: 'model' | 'mock';
  /** The model for this request; absent means the server's default. */
  model?: AgentModelChoice;
}

export const defaultConfig = (): HarnessConfig => ({
  rules: RULES.filter((r) => r.defaultOn).map((r) => r.id),
  skills: SKILLS.filter((s) => s.defaultOn).map((s) => s.id),
  hooks: HOOKS.filter((h) => h.defaultOn).map((h) => h.id),
  source: 'model',
});

/** `status` in `.connor.jsonc`. */
export type ComponentStatus = 'draft' | 'approved';
/** `locked` exists only in the browser. */
export type NodeStatus = ComponentStatus | 'locked';
/** The description against the current code facts. */
export type Freshness = { state: 'unreviewed' } | { state: 'fresh' } | { state: 'stale'; reason: string };

export interface FlowNode {
  id: string;
  slug: string;
  folder: string;
  parent: string | null;
  title: string;
  oneLiner: string;
  paragraph: string;
  spec: string[];
  hasAgentsMd: boolean;
  hasConnorFile: boolean;
  /** Components mode: the code facts changed since the description was reviewed. */
  status: ComponentStatus;
  freshness: Freshness;
  x: number;
  y: number;
  kind?: NodeKind;
  line?: number | null;
  language?: string | null;
  childCount?: number;
  loc?: number;
  signature?: string | null;
  entry?: boolean;
  /** Component role (`rust-crate`, `rust-module`, `ts-package`, `root`, `folder`). */
  role?: string | null;
}

export type GraphMode = 'files' | 'functions' | 'components';

export interface TraceResult {
  from: string;
  order: string[];
  nodes: FlowNode[];
  edges: FlowEdge[];
}

export type NodeKind = 'folder' | 'file' | string;

export interface ExploredLevel {
  path: string;
  kind: 'folder' | 'file';
  nodes: FlowNode[];
  edges: FlowEdge[];
  truncated: boolean;
}

export interface FlowEdge {
  from: string;
  to: string;
  kind?: string;
  label?: string | null;
  evidence?: string | null;
  inferred?: boolean;
  dataType?: string | null;
}

export interface GraphResponse {
  version: number;
  mode: GraphMode;
  commit: string;
  workspaceRoot: string;
  nodes: FlowNode[];
  edges: FlowEdge[];
  source: string;
  warning?: string;
  /** Components mode: each spec's declared `uses` (kind `uses`), kept apart from code edges. */
  declared?: FlowEdge[];
  /** Components mode: HEAD, uncommitted changes, specs and index keys of this graph. */
  snapshot?: CheckSnapshot;
}

/** A review item: `locked` = submitted; a locked item always has an answer. */
export type ItemState =
  | { kind: 'open' }
  | { kind: 'drafted'; answer: string; revised: boolean }
  | { kind: 'locked'; answer: string };

export type ReviewItemStatus = 'unanswered' | 'answered' | 'edited' | 'locked';

export interface ReviewItem {
  id: string;
  title: string;
  prompt: string;
  options: string[];
  state: ItemState;
  comments: string[];
  expandedDetail?: string | null;
  targetFiles?: string[];
}

/** An agent thread's review queue (`/api/agent/threads/{id}/queue`). */
export interface ThreadQueue {
  threadId: string;
  title?: string | null;
  scope: string;
  goal: string;
  items: ReviewItem[];
  active: number;
  lastReply?: string | null;
}

/** A staged answer targets a file outside the thread's scope; nothing was saved. */
export interface BlockedTarget {
  targetPath: string;
  activeScope: string;
  reason: string;
}

export interface QueueSubmitResult {
  queue: ThreadQueue;
  saved: number;
  blocked?: BlockedTarget | null;
}

export interface QueueCount {
  threadId: string;
  items: number;
}

export interface UsageLogEntry {
  /** False when the provider reported these token counts. */
  estimated?: boolean;
  id: string;
  timestampMs: number;
  model: string;
  source: string;
  scopeFolder: string;
  inputTokens: number;
  outputTokens: number;
  cachedTokens: number;
  injectedAgentsFiles: string[];
  compiledSystemPrompt: string;
}

// --- Agent threads (native agent loop, /api/agent/*) ---

export type Approval =
  | { kind: 'write'; path: string; reason: string }
  | { kind: 'command'; argv: string[] }
  | { kind: 'unsandboxed'; argv: string[]; output: string }
  | { kind: 'mcp'; server: string; tool: string; input: unknown }
  | { kind: 'turn_gate'; reason: string };

export type AgentDecision = 'allow_once' | 'allow_always' | 'deny';

export type TranscriptEntry =
  | { kind: 'user'; text: string }
  | { kind: 'assistant'; text: string; fork_at?: number }
  | { kind: 'tool_call'; id: string; name: string; input: unknown }
  | { kind: 'tool_result'; id: string; content: string; is_error: boolean }
  /** What `@path` mentions attached, e.g. `attached: 1 file (a.rs)`. */
  | { kind: 'notice'; text: string }
  /** A logged run event shown as a notice line (compaction, a check, a hook, …); see `eventNote`. */
  | { kind: 'event'; event: AgentEvent }
  /** An attached image; the file is at `GET …/attachments/{sha256}`. */
  | { kind: 'image'; sha256: string; media_type: string; name?: string | null; width?: number | null; height?: number | null; bytes: number };

export type AgentThreadStatus = 'working' | 'blocked' | 'idle' | 'done';

export interface AgentThreadHeader {
  id: string;
  /** Where the thread stands; absent on a thread just created. */
  status?: AgentThreadStatus;
  goal: string;
  /** The thread's own name (`/rename`); absent = lists show the goal. */
  title?: string;
  provider: string;
  model: string;
  created_ms: number;
  /** The thread this one was forked or handed off from, or that delegated to it. */
  parent?: string;
  /** The parent's `delegate` tool call that started this thread (a delegated sub-agent). */
  delegated_by_call?: string;
  /** Hidden from thread lists (`/archive`); absent = shown. */
  archived?: boolean;
  /** The first user message, on one line, cut to 80 characters; absent = none yet. */
  preview?: string;
  /** Last activity (the newest save), ms. */
  last_ms?: number;
  /** The thread's scope at its newest save. */
  scope?: string;
}

export interface AgentThreadView {
  id: string;
  scope: string;
  goal: string;
  /** The thread's own name (`/rename`); null = lists show the goal. */
  title?: string | null;
  provider: string;
  model: string;
  /** The thread's own reasoning effort (`/effort`); null = the server default. */
  effort?: string | null;
  parent: string | null;
  /** The thread's git worktree; null = it runs in the main tree. */
  worktree?: AgentWorktree | null;
  /** Things to tell the user about this response (e.g. what a fork did not carry over). */
  notices?: string[];
  /** A run is in progress on this server: follow it on `GET …/events`. */
  running?: boolean;
  pending: Approval | null;
  /** The delegated child thread that asks for `pending`; the decision resumes it. */
  pendingChild?: string | null;
  transcript: TranscriptEntry[];
  summary: string | null;
  contextTokens: number;
  /** `[context]` notes waiting for the next message; editable until it is sent. */
  pendingContext?: string | null;
  /** Plan mode (`/plan`): the agent reads and proposes; writes and other commands are refused. */
  plan?: boolean;
  /** The model's todo list (`todo` tool); each call replaces it. */
  todos?: TodoItem[];
}

/** One item of the model's todo list. */
export interface TodoItem {
  text: string;
  status: 'pending' | 'in_progress' | 'done';
}

/** POST /api/agent/threads/{id}/mentions: what `@path` mentions attached. */
export interface MentionsResponse {
  /** The text to send (`@@` is now `@`). */
  message: string;
  attached: string[];
  skipped: { path: string; reason: string }[];
  /** One line for the user, e.g. `attached: 2 files (a.rs, b.md)`; null = no files. */
  summary: string | null;
  thread: AgentThreadView;
}

/** GET /api/agent/threads/{id}/status (`/status`). */
export interface ThreadStatus {
  threadId: string;
  goal: string;
  scope: string;
  provider: string;
  model: string;
  /** null when the provider has no effort setting. */
  effort: string | null;
  /** True when the thread chose its effort; false = the server default. */
  effortSet: boolean;
  /** The variable to set when the provider has no key. */
  missingKey: string | null;
  worktree: { path: string; branch: string } | null;
  /** Tokens the last model call used. */
  contextTokens: number;
  /** Every model call of the thread, summed. */
  usage: { input_tokens: number; output_tokens: number; cache_read_tokens: number; cache_write_tokens: number };
  /** 0 = never compacts automatically. */
  compactAtTokens: number;
  sandbox: string;
  mcp: { name: string; state: 'running' | 'starting' | 'stopped' | 'failed'; error?: string }[];
  notes: string[];
}

/** A provider and one of its model ids. */
export interface AgentModelChoice {
  provider: string;
  model: string;
}

/** GET /api/agent/models */
export interface AgentModels {
  /** The server's model (CONNOR_PROVIDER / CONNOR_MODEL); null when it has no key. */
  default: AgentModelChoice | null;
  /** Curated models of each provider with a key, plus the default. */
  available: (AgentModelChoice & { label: string })[];
  /** Providers with a key. */
  providers: string[];
}

/** Only the event fields the panel reads; the server sends ACP-shaped events. */
export type AgentEvent =
  | { type: 'notice'; text: string }
  | { type: 'scope_changed'; scope: string }
  | { type: 'step_limit'; steps: number }
  | { type: 'hook'; event: string; command: string; outcome: string; text: string | null }
  | { type: 'done'; stop: unknown }
  | { type: string; [key: string]: unknown };

export interface AgentRunResponse {
  end: 'done' | 'paused' | 'step_limit' | 'blocked' | 'cancelled';
  events: AgentEvent[];
  thread: AgentThreadView;
}

/** POST /api/agent/threads/{id}/start: the run goes on in the background. */
export interface AgentRunStarted {
  running: boolean;
  thread: AgentThreadView;
}

/** The body of the `start` route: what the run does. */
export type AgentStartBody =
  | { message: { text: string; images?: ImageBody[] } }
  | { decision: { decision: AgentDecision } }
  | { command: { argv: string[] } }
  | { compact: { focus?: string } };

/** The last `GET …/events` message: the run's result, or `idle` (no run), or a failure. */
export interface AgentRunEnded {
  idle?: boolean;
  error?: string;
  end: AgentRunResponse['end'];
  thread: AgentThreadView;
}

// --- connor check (/api/check) ---

export interface FilePreview {
  path: string;
  sha: string;
  size: number;
  binary: boolean;
  truncated: boolean;
  text: string;
}

export interface CheckDiagnostic {
  file: string;
  line: number | null;
  code: string;
  message: string;
  help: string | null;
  component: string | null;
  target: string | null;
}

export interface ComponentIntent {
  component: string;
  file: string;
  uses: string[];
  never: string[];
}

/** What a claim states. */
export type ClaimKind = 'uses' | 'never' | 'flow_step' | 'transition';

/** One verdict per claim. */
export type ClaimVerdict =
  | { state: 'proven' }
  | { state: 'violated' }
  | { state: 'open' }
  | { state: 'excepted'; reason: string }
  | { state: 'unchecked'; why: string };

/** One claim of a spec, with its verdict (see `docs/check.md`). */
export interface CheckClaim {
  id: string;
  component: string;
  kind: ClaimKind;
  file: string;
  line: number | null;
  /** Source folder: the component, or a step's `from`. */
  from: string;
  to: string;
  label: string;
  /** The flow or machine name. */
  group?: string;
  verdict: ClaimVerdict;
  detail?: string;
  /** A proven flow step: the references that back it, in call order. */
  witness?: WitnessHop[];
}

/** One reference of a witness path: `from` calls or uses `to` at `file:line`. */
export interface WitnessHop {
  /** Graph node id of the enclosing function; absent for code outside a function. */
  from?: string | null;
  fromName?: string | null;
  fromFolder?: string | null;
  to: string;
  toName: string;
  toFolder?: string | null;
  file: string;
  line: number;
}

/** A finding covered by an `allow`. */
export interface CheckException {
  code: string;
  component: string;
  target: string;
  reason: string;
  file: string;
  line: number | null;
}

/** What a check or graph was computed from. */
export interface CheckSnapshot {
  head: string;
  dirty: boolean;
  changes: string;
  specs: string;
  index: string;
  id: string;
}

export interface SpecEndpoint {
  folder: string;
  symbol: string | null;
}

export interface SpecFlow {
  name: string;
  line: number;
  steps: { from: SpecEndpoint; to: SpecEndpoint; kind: 'call' | 'type_use' | 'reach'; branch?: boolean; within?: number; line: number }[];
  emits: { event: SpecEndpoint; line: number }[];
}

/** A layer or tag name with its line. */
export interface SpecNamed {
  name: string;
  line: number;
}

export interface SpecView {
  component: string;
  flows: SpecFlow[];
  /** `layer <name>` (children inherit it). */
  layer?: SpecNamed;
  /** `tag <name>, …` (children inherit them). */
  tags?: SpecNamed[];
  /** Root only: `layers top > … > bottom`. */
  layers?: SpecNamed[];
  /** Root only: `tag a never tag b`. */
  tag_rules?: { from: string; to: string; line: number }[];
}

/** A set of components that depend on each other (C0015), not covered by an `allow`. */
export interface CheckCycle {
  id: string;
  members: string[];
  edges: { from: string; to: string }[];
}

export interface CheckResponse {
  diagnostics: CheckDiagnostic[];
  claims: CheckClaim[];
  exceptions: CheckException[];
  snapshot: CheckSnapshot;
  intents: ComponentIntent[];
  specs: SpecView[];
  cycles: CheckCycle[];
}

export interface HeatReport {
  range: string;
  components: Record<string, number>;
}

/** One full `connor check` run saved for a commit (`GET /api/check/history`). */
export interface HistoryEntry {
  atMs: number;
  /** The run saw uncommitted changes. */
  dirty: boolean;
  index: string;
  total: number;
  /** Component folder -> findings (components with none are left out). */
  components: Record<string, number>;
}

export interface TrendCommit {
  sha: string;
  subject: string;
  /** Commit time, Unix seconds. */
  time: number;
  /** `null` when no full check ran on this commit. */
  entry: HistoryEntry | null;
}

/** The last commits on HEAD's first-parent line, oldest first. */
export interface FindingsTrend {
  commits: TrendCommit[];
}

/** Calls observed at runtime from one component into another (`POST /api/graph/runtime`). */
export interface RuntimeEdge {
  from: string;
  to: string;
  count: number;
  /** Span names that crossed the boundary. */
  examples: string[];
}

export interface RuntimeReport {
  edges: RuntimeEdge[];
  /** Records whose location maps to no component. */
  unmapped: number;
  records: number;
  /** Lines that are not JSON. */
  skipped: number;
}

export interface GraphDiff {
  base: string;
  baseCommit: string;
  addedNodes: string[];
  removedNodes: string[];
  addedEdges: [string, string][];
  removedEdges: [string, string][];
}

/** POST /api/agent/threads/{id}/preview: what a send would put in front of the model. */
export interface PromptWrapFields {
  systemPrefix?: string;
  systemSuffix?: string;
  userPrefix?: string;
  userSuffix?: string;
}

export interface PromptPreview {
  userMessage: string;
  system: string;
  items: { source: string; tokens: number; rule: boolean }[];
  totalTokens: number;
  wraps: { folder: string; prompt: PromptWrapFields }[];
  promptHooks: string[];
}

/** POST /api/agent/threads/{id}/fork body. */
export interface AgentForkBody {
  /** A transcript `fork_at`; omitted = after the last finished turn. */
  keep?: number;
  scope?: string;
  goal?: string;
  mode: 'full' | 'summary';
  provider?: string;
  model?: string;
}

export interface AgentWorktree {
  /** Repo-relative, `.connor-state/worktrees/<id>`. */
  path: string;
  /** `connor/<id>`; Connor never merges it. */
  branch: string;
  /** Commit the branch started from. */
  base: string;
  /** False after removal; the next run restores it from the branch. */
  exists: boolean;
}

/** A change an agent asked for in another component (`request_change`). GET /api/requests */
export interface ChangeRequest {
  id: string;
  created_ms: number;
  from_thread: string;
  from_scope: string;
  /** Repo-relative component folder. */
  component: string;
  title: string;
  details: string;
  status: 'open' | 'accepted' | 'dismissed';
  /** The thread opened from it (accepted). */
  thread_id?: string;
}

/** GET /api/agent/threads/{id}/diff */
export interface WorktreeDiff {
  branch: string;
  base: string;
  files: string[];
  diff: string;
  truncated: boolean;
  /** Files with uncommitted changes in the worktree. */
  uncommitted: number;
}

/** What a slash-command argument names (GET /api/commands). */
export type CommandArgKind = 'text' | 'thread' | 'model' | 'component' | 'path' | 'command';

export interface CommandArg {
  name: string;
  kind: CommandArgKind;
  required: boolean;
}

/** One slash command of the catalog shared with the terminal UI. */
export interface CommandSpec {
  /** Without the `/`. */
  name: string;
  aliases: string[];
  args: CommandArg[];
  summary: string;
  details: string;
  group: string;
  surfaces: { tui: boolean; web: boolean };
  needsThread: boolean;
  /** Also runs while the agent works. */
  readOnly: boolean;
  /** Set on a custom command (`.connor/commands/<name>.md`). */
  custom?: CustomCommand;
}

/** A custom command file (`.connor/commands/<name>.md`) of the thread's scope. */
export interface CustomCommand {
  name: string;
  /** Empty when the file gives none. */
  description: string;
  argumentHint: string | null;
  /** `provider/model`: the thread switches to it before the prompt is sent. */
  model: string | null;
  /** Folder to run in; a different scope starts a new thread there. */
  scope: string | null;
  template: string;
  /** Repo-relative path of the file. */
  source: string;
}

/** GET /api/commands */
export interface CommandCatalog {
  groups: { id: string; label: string }[];
  commands: CommandSpec[];
  /** Custom commands of the thread's scope (`?thread=`), and skipped files. */
  custom?: { commands: CustomCommand[]; warnings: string[] };
}

/** `GET /api/search`: chart search over folders, files and SCIP symbols. */
export interface RepoSearch {
  folders: string[];
  files: string[];
  symbols: { name: string; kind: string; file: string; line: number }[];
  /** Why symbols are missing (no SCIP index); null otherwise. */
  symbolsNote?: string | null;
}

/** The result of `POST /api/graph/refresh`. */
export interface RefreshResult {
  refreshed: string[];
  failed: { component: string; error: string }[];
}

/** The `images` item of `POST …/messages`. */
export interface ImageBody {
  media_type: string;
  data: string;
  name: string;
}
