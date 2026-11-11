// Types that match the Rust API types come from `generated.ts` (see `apps/backend/src/routes/contract_test.rs`).
// The others are hand-written; `generated.check.ts` keeps them in step with the server.
export type {
  AgentDecision,
  AttentionReport,
  ThreadAttention,
  ThreadWorktree,
  AgentRunEnded,
  AgentStartBody,
  AgentWorktree,
  ApplyCommit,
  ApplyMethod,
  ApplyOutcome,
  ApplyPreview,
  ApplyReply,
  Approval,
  BlockedTarget,
  CheckCoverage,
  CheckException,
  CheckSnapshot,
  ClaimKind,
  ClaimVerdict,
  CodeExplanation,
  CommandArg,
  CommandArgKind,
  ComponentIntent,
  ComponentStatus,
  ContextUse,
  CostEstimate,
  CoverageGap,
  CoverageRule,
  CustomCommand,
  EdgeMark,
  EvidenceSummary,
  FilePreview,
  FindingsTrend,
  ForgeLink,
  Freshness,
  GraphDiff,
  HeatReport,
  HistoryEntry,
  InstanceUsage,
  ItemState,
  ModelPrice,
  NotifySettings,
  PrCheck,
  PrComment,
  PrDraft,
  PreviewFinding,
  PriceRow,
  PromptPreview,
  PromptWrapFields,
  PrPanel,
  QueueCount,
  QueueSubmitResult,
  RateLimit,
  RunActionState,
  RunActionView,
  RunEvent,
  RunPhase,
  RunPhaseView,
  RuntimeEdge,
  RuntimeReport,
  RunTransition,
  SettingLock,
  SpecApplied,
  SpecPreview,
  SpecProposal,
  StatementProposal,
  ThreadForge,
  ThreadQueue,
  TodoItem,
  ToggleDef,
  TrendCommit,
  TreeGitStatus,
  TreeStatus,
  TreeStatusEntry,
  TurnGateView,
  UsageReport,
  WorktreeDiff,
  WorktreeTerminal,
  QueuedMessage,
  AgentQueueReply,
} from './generated';
import type {
  AgentWorktree,
  ThreadWorktree,
  Approval,
  CheckCoverage,
  CheckException,
  CheckSnapshot,
  ClaimKind,
  ClaimVerdict,
  CommandArg,
  ComponentIntent,
  ComponentStatus,
  ContextUse,
  CostEstimate,
  CustomCommand,
  EdgeMark,
  EvidenceSummary,
  Freshness,
  ItemState,
  QueuedMessage,
  RateLimit,
  RunPhaseView,
  SettingLock,
  StatementProposal,
  TodoItem,
  ToggleDef,
  TurnGateView,
} from './generated';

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

/** `locked` exists only in the browser. */
export type NodeStatus = ComponentStatus | 'locked';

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
  /** Components mode: where the pair is known from (`declared`, `code`; the UI adds
   *  `runtime` from an imported trace). */
  marks?: EdgeMark[];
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

/** A thread's attention state; `done` and `error` last until the thread is opened. */
export type AgentThreadStatus = 'working' | 'blocked' | 'idle' | 'done' | 'error';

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
  /** The lead's `spawn_thread` tool call that started this thread (#657); it has its own worktree and run. */
  spawned_by_call?: string;
  /** A lead thread (#657): set only by the user when the thread is made. */
  orchestrate?: boolean;
  /** Wake on child done (#780): a lead run starts when one of its threads ends; only the user sets it. */
  wake_on_child_done?: boolean;
  /** Hidden from thread lists (`/archive`); absent = shown. */
  archived?: boolean;
  /** The first user message, on one line, cut to 80 characters; absent = none yet. */
  preview?: string;
  /** Last activity (the newest save), ms. */
  last_ms?: number;
  /** The thread's scope at its newest save. */
  scope?: string;
  /** Tokens of every model call, summed (zero for a CLI instance: see `cost.tokensReported`). */
  usage?: TokenUsage;
  /** The estimated cost of `usage` at the thread's current model. */
  cost?: CostEstimate;
  /** The rate limit the last run stopped on, while it holds. */
  rate_limit?: RateLimit;
  /** Seconds a `working` run has sent no event, once past the server's stall limit. */
  stalled_secs?: number;
  /** A lead whose `wait_threads` a server restart interrupted (#657): it waits for the user's Resume. */
  interrupted_wait?: boolean;
  /** The name of the schedule that started this thread (#784); absent = the user did. */
  scheduled?: string;
  /** The thread's own git worktree and branch; absent = it works in the main tree. */
  worktree?: ThreadWorktree;
}

export interface TokenUsage {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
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
  /** A lead's `wait_threads` that a server restart interrupted (#657); nothing runs until Resume. */
  interruptedWait?: { threads: number; remainingSecs: number } | null;
  /** Messages queued on the thread (#781), oldest first; the first starts when a run ends done. */
  queued?: QueuedMessage[];
  /** Parts of the system prompt turned off for this thread, and files pinned in it (#728). */
  promptParts?: { off: string[]; pins: string[] };
  /** Tool calls per tool and the pack sections they named (#728). */
  contextUse?: ContextUse;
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
  usage: TokenUsage;
  /** The estimated cost of `usage`, with its price source (table date). */
  cost: CostEstimate;
  /** 0 = never compacts automatically. */
  compactAtTokens: number;
  sandbox: string;
  mcp: { name: string; state: 'running' | 'starting' | 'stopped' | 'failed'; error?: string }[];
  /** Whether the turn-end gate runs; `reason` says why not. */
  turnGate: TurnGateView;
  notes: string[];
  /** The run phase as last saved, and the transition that led to it. */
  run: RunPhaseView;
}

/** A provider and one of its model ids. */
export interface AgentModelChoice {
  provider: string;
  model: string;
}

/** GET /api/agent/models */
export interface AgentModels {
  /** The server's API model (CONNOR_PROVIDER / CONNOR_MODEL); null when it has no key or
   * the default is a CLI instance. A named API instance comes as `instance`. */
  default: (AgentModelChoice & { instance?: string }) | null;
  /** What `model.provider` names: `anthropic`, `openrouter:work` or `cli:<id>` (#669). */
  defaultProvider?: string;
  /** Why `model.provider` cannot be used (an unknown instance). */
  defaultError?: string;
  /** Curated models of each provider with a key, plus the default. */
  available: (AgentModelChoice & { label: string })[];
  /** Providers with a key. */
  providers: string[];
  /** CLI provider instances (`~/.connor/providers.jsonc`); a thread moves to one as
   * provider `cli:<id>` (a new agent session, seeded with the history handoff). */
  instances?: AgentCliInstance[];
  /** `model.*` keys the managed settings lock; another value is refused with the reason. */
  locks?: SettingLock[];
}

/** A CLI provider instance and whether it can start now. */
export interface AgentCliInstance {
  id: string;
  driver: string;
  displayName: string;
  available: boolean;
  reason?: string | null;
  adapter?: string | null;
  configDir: string;
  /** The last 5-hour and weekly quota windows its adapter reported (#669). */
  quota?: CliQuota;
}

/** A quota window exactly as the CLI's ACP adapter reported it. */
export interface QuotaWindow {
  /** `five_hour`, `seven_day`, `seven_day_opus`, … */
  kind: string;
  /** As reported (the Claude SDK's `utilization`); absent = not sent. */
  utilization?: number;
  resetsAtMs?: number;
  status?: string;
  seenMs: number;
}

/** A CLI instance's last reported quota; a missing window is n/a, never estimated. */
export interface CliQuota {
  fiveHour?: QuotaWindow | null;
  weekly?: QuotaWindow | null;
  windows: Record<string, QuotaWindow>;
}

/** A delegated child thread's state, as the caller's stream gets it. */
export interface ChildProgress {
  /** Model calls of the child's run so far. */
  steps: number;
  phase: RunPhaseView['phase'];
  tool: string | null;
  todos_done: number;
  todos_total: number;
}

/** Only the event fields the panel reads; the server sends ACP-shaped events. */
export type AgentEvent =
  | { type: 'notice'; text: string }
  | { type: 'scope_changed'; scope: string }
  | { type: 'step_limit'; steps: number }
  | { type: 'hook'; event: string; command: string; outcome: string; text: string | null }
  | { type: 'done'; stop: unknown }
  /** A piece of the reply (or of the model's reasoning) while the model call streams. */
  | { type: 'message_delta' | 'reasoning_delta'; text: string }
  /** The stream broke and the model call starts again: the pieces so far are void. */
  | { type: 'stream_reset' }
  /** What the child of a running `delegate` call does now (display only). */
  | { type: 'delegate_progress'; tool_call_id: string; child_thread: string; component: string; progress: ChildProgress }
  /** A lead's `wait_threads` call waits on `threads` threads (#657; display only). */
  | { type: 'threads_waiting'; tool_call_id: string; threads: number }
  /** The run machine took a transition. */
  | ({ type: 'phase' } & RunPhaseView)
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

// --- connor check (/api/check) ---

export interface CheckDiagnostic {
  file: string;
  line: number | null;
  code: string;
  message: string;
  help: string | null;
  component: string | null;
  target: string | null;
}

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
  /** A proven claim: the references that back it, in call order (a flow step's call
   *  chain; a `uses`: the smallest reference). */
  witness?: WitnessHop[];
  /** A `never direct` claim (chains through other components do not count). */
  direct?: boolean;
  /** A `holds` claim whose `by` lines all name usable tests: its strongest test's tier. */
  tier?: EvidenceTier;
}

/** How strong the evidence of a `holds` claim is (see `docs/check.md`). */
export type EvidenceTier = 'example' | 'property' | 'proof';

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

/** A `machine` block: its states are the variants of `states_enum`. */
export interface SpecMachine {
  name: string;
  line: number;
  states_enum: SpecEndpoint;
  table: SpecEndpoint;
  initial: string;
  terminal: string[];
  transitions: { from: string; to: string; event: string; line: number }[];
  /** `via` null: `invariant never <from> -> <to>`. */
  invariants: { from: string; to: string; via: string | null; line: number }[];
}

export interface SpecView {
  component: string;
  flows: SpecFlow[];
  /** `machine` blocks (C0016, C0017). */
  machines?: SpecMachine[];
  /** `machine` blocks with `compose`: model-checked together (C0017). */
  compositions?: { name: string; line: number; machines: { folder?: string; name: string }[] }[];
  /** `layer <name>` (children inherit it). */
  layer?: SpecNamed;
  /** `tag <name>, …` (children inherit them). */
  tags?: SpecNamed[];
  /** Root only: `layers top > … > bottom`. */
  layers?: SpecNamed[];
  /** Root only: `tag a never tag b`. */
  tag_rules?: { from: string; to: string; line: number }[];
  /** `shared`: its line. Any component may use this one without a `uses` entry (#723). */
  shared?: number;
  /** `icon <name>`: the component's picture on the chart (#824). */
  icon?: SpecNamed;
}

/** A set of components that depend on each other (C0015), not covered by an `allow`. */
export interface CheckCycle {
  id: string;
  members: string[];
  edges: { from: string; to: string }[];
}

export interface CheckResponse {
  diagnostics: CheckDiagnostic[];
  /** How the `holds` evidence stands; absent from older servers. */
  evidence?: EvidenceSummary;
  claims: CheckClaim[];
  exceptions: CheckException[];
  snapshot: CheckSnapshot;
  intents: ComponentIntent[];
  specs: SpecView[];
  cycles: CheckCycle[];
  /** Absent from servers before spec coverage. */
  coverage?: CheckCoverage;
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
  /** Statements the model proposed, written only when the user accepts them. */
  statements?: StatementProposal[];
}

/** The `images` item of `POST …/messages`. */
export interface ImageBody {
  media_type: string;
  data: string;
  name: string;
}

/** One rule edit of a component's `.connor.md` (`SpecEdit` in `spec/edits.rs`). */
export type SpecEdit =
  | { kind: 'add_uses' | 'remove_uses' | 'add_never' | 'remove_never'; target: string }
  | { kind: 'set_layer'; layer: string | null }
  | { kind: 'add_tag' | 'remove_tag'; tag: string }
  | { kind: 'add_expose' | 'remove_expose'; name: string }
  | { kind: 'set_effects'; effects: string[] }
  | { kind: 'add_allow'; code: string; target: string; reason: string; until?: string }
  | { kind: 'remove_allow'; code: string; target: string }
  | { kind: 'to_unverified'; text: string; reason: string }
  | { kind: 'to_holds'; text: string; by: string[] };
