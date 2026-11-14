import { get, getText, post, put, request } from './http.js';
import type { CatalogProvider, ModelCatalogReply } from './generated.js';
import type {
  AttentionReport,
  NotifySettings,
  RefreshResult,
  AgentDecision,
  CheckResponse,
  FilePreview,
  CodeExplanation,
  FindingsTrend,
  GraphDiff,
  HeatReport,
  RuntimeReport,
  AgentRunResponse,
  AgentRunStarted,
  AgentStartBody,
  AgentThreadHeader,
  AgentThreadView,
  PlanPreview,
  PlanProposal,
  AgentForkBody,
  AgentModelChoice,
  AgentModels,
  ChangeRequest,
  MentionsResponse,
  WorktreeDiff,
  WorktreeTerminal,
  ApplyMethod,
  ApplyPreview,
  ApplyReply,
  RunActionView,
  SpecApplied,
  SpecEdit,
  SpecProposal,
  PrDraft,
  PrPanel,
  ThreadForge,
  PromptPreview,
  RepoSearch,
  ExploredLevel,
  FlowNode,
  GraphMode,
  GraphResponse,
  HarnessConfig,
  QueueCount,
  QueueSubmitResult,
  StatementProposal,
  ThreadQueue,
  ThreadStatus,
  TraceResult,
  TreeStatus,
  TurnGateView,
  UsageLogEntry,
} from './types.js';
import type {
  AgentQueueReply,
  ExpandReply,
  FactsApproved,
  FileSaved,
  HealthReply,
  InferReply,
  LayoutReply,
  LayoutSaved,
  OkReply,
  ReviseReply,
  StatementsWritten,
  ThreadSearchReply,
  UsageReply,
} from './generated.js';

export const api = {
  health: () =>
    get<HealthReply>('/api/health'),
  graph: (mode: GraphMode = 'components') =>
    get<GraphResponse>(`/api/graph?mode=${mode}`),
  trace: (from: string, mode: GraphMode = 'functions') =>
    get<TraceResult>(`/api/graph/trace?mode=${mode}&from=${encodeURIComponent(from)}`),
  exportArchify: (mode: GraphMode) => get<unknown>(`/api/graph/export?mode=${mode}`),
  layout: (mode: GraphMode) =>
    get<LayoutReply>(`/api/graph/layout?mode=${mode}`),
  saveLayout: (mode: GraphMode, positions: Record<string, [number, number]>, replace = false) =>
    post<LayoutSaved>(`/api/graph/layout?mode=${mode}`, { positions, replace }),
  /** Chart search: folders, files and symbols matching `query`. */
  search: (query: string) => get<RepoSearch>(`/api/search?query=${encodeURIComponent(query)}`),
  /** The user trusts this repo: Connor may run its tests, hooks and tools. */
  trustRepo: () => post<OkReply>('/api/trust', {}),
  /** Threads whose transcript, title or goal holds every term of `query`. */
  searchThreads: (query: string) => get<ThreadSearchReply>(`/api/agent/threads/search?q=${encodeURIComponent(query)}`),
  /** One folder or file level. `all`: the Files tree, with every entry (build output,
   *  `.git`, Connor's folders, secrets by name); the chart leaves those out. */
  explore: (path: string, all = false) =>
    get<ExploredLevel>(`/api/explore?path=${encodeURIComponent(path)}${all ? '&all=true' : ''}`),
  /** Git status of the workspace root, for the file tree colours. */
  treeStatus: () => get<TreeStatus>('/api/explore/status'),
  generate: (goal: string, scopeFolder: string, config: HarnessConfig) =>
    post<GraphResponse>('/api/generate', { goal, scopeFolder, config }),
  expand: (goal: string, config: HarnessConfig, node: FlowNode) =>
    post<ExpandReply>('/api/expand', { goal, config, node }),
  revise: (goal: string, config: HarnessConfig, node: FlowNode, comments: string[]) =>
    post<ReviseReply>('/api/revise', { goal, config, node, comments }),
  /** Item counts of the threads that have a queue. */
  agentQueues: () => get<QueueCount[]>('/api/agent/queues'),
  /** The newest thread of `scope`, or a new one, as a queue. */
  openScopeQueue: (scope: string, goal: string, title?: string) =>
    post<ThreadQueue>('/api/agent/queues/open', { scope, goal, title }),
  threadQueue: (threadId: string) => get<ThreadQueue>(`/api/agent/threads/${threadId}/queue`),
  queueAskItems: (threadId: string, request: string, config: HarnessConfig) =>
    post<ThreadQueue>(`/api/agent/threads/${threadId}/queue/items`, { request, config }),
  queueStage: (
    threadId: string,
    payload: { itemId: string; answer?: string; comment?: string; activeItemIndex?: number },
  ) => post<ThreadQueue>(`/api/agent/threads/${threadId}/queue/stage`, payload),
  queueReopen: (threadId: string, itemId: string) =>
    post<ThreadQueue>(`/api/agent/threads/${threadId}/queue/reopen`, { itemId }),
  queueSplit: (threadId: string, itemId: string, config: HarnessConfig, question?: string) =>
    post<ThreadQueue>(`/api/agent/threads/${threadId}/queue/split`, { itemId, config, question }),
  /** `statements`: what the user accepted from a `confirm` (`[]` submits without writing any). */
  queueSubmit: (threadId: string, allowTargets?: string[], statements?: string[]) =>
    post<QueueSubmitResult>(`/api/agent/threads/${threadId}/queue/submit`, {
      ...(allowTargets ? { allowTargets } : {}),
      ...(statements ? { statements } : {}),
    }),
  /** Writes statements a model proposed, after the user accepted them. */
  acceptStatements: (folder: string, statements: string[], purpose?: string) =>
    post<StatementsWritten>('/api/graph/statements', { folder, statements, ...(purpose ? { purpose } : {}) }),
  queueWiden: (threadId: string, target: string) =>
    post<ThreadQueue>(`/api/agent/threads/${threadId}/queue/widen`, { target }),
  usage: () =>
    get<UsageReply>('/api/usage'),
  agentThreads: () => get<AgentThreadHeader[]>('/api/agent/threads'),
  /** The needs-you queue: threads that are not idle or archived, with a count per state. */
  agentAttention: () => get<AttentionReport>('/api/agent/attention'),
  markAgentThreadSeen: (id: string) => post<OkReply>(`/api/agent/threads/${id}/seen`, {}),
  notifySettings: () => get<NotifySettings>('/api/agent/notify'),
  /** `orchestrate`: a lead thread (#657), which may start and follow threads; only set here. */
  createAgentThread: (scope: string, goal: string, model?: AgentModelChoice, orchestrate?: boolean) =>
    post<AgentThreadView>('/api/agent/threads', { scope, goal, ...(model ?? {}), ...(orchestrate ? { orchestrate: true } : {}) }),
  /** `/issue`: a new thread from a GitHub issue or pull request (`123`, `#123`, `owner/repo#123`, URL). */
  createAgentThreadFromIssue: (scope: string, issue: string, model?: AgentModelChoice) =>
    post<AgentThreadView>('/api/agent/threads', { scope, issue, ...(model ?? {}) }),
  /** The thread's issue and pull request (no call to GitHub). */
  threadForge: (id: string) => get<ThreadForge>(`/api/agent/threads/${id}/forge`),
  /** A drafted pull request; nothing is pushed. */
  draftPr: (id: string) => get<PrDraft>(`/api/agent/threads/${id}/pr/draft`),
  /** The confirmed draft: push the branch and open the pull request (or push to it). */
  createPr: (id: string, body: { title: string; body: string; branch: string; base: string; commit: boolean }) =>
    post<ThreadForge>(`/api/agent/threads/${id}/pr`, body),
  prChecks: (id: string) => get<PrPanel>(`/api/agent/threads/${id}/pr/checks`),
  prCheckPrompt: (id: string, check: number) => get<{ text: string }>(`/api/agent/threads/${id}/pr/checks/${check}/prompt`),
  agentModels: () => get<AgentModels>('/api/agent/models'),
  refreshCliModels: (instance: string) => post<CatalogProvider>(`/api/agent/models/cli/${encodeURIComponent(instance)}/refresh`),
  modelCatalog: (refresh = false) => get<ModelCatalogReply>(`/api/agent/models/catalog${refresh ? '?refresh=true' : ''}`),
  /** The catalog with the repo root's custom commands merged (`setupApi.catalog` for a thread). */
  setAgentModel: (id: string, model: AgentModelChoice) =>
    post<AgentThreadView>(`/api/agent/threads/${id}/model`, model),
  setAgentEffort: (id: string, effort: string) => post<AgentThreadView>(`/api/agent/threads/${id}/effort`, { effort }),
  agentStatus: (id: string) => get<ThreadStatus>(`/api/agent/threads/${id}/status`),
  /** `/wake on|off` and Fleet (#780): wake on child done of a lead thread; only the user sets it. */
  setAgentWake: (id: string, on: boolean) => post<AgentThreadHeader>(`/api/agent/threads/${id}/wake`, { on }),
  /** `/plan`: plan mode on or off for the thread's next calls. */
  setAgentPlan: (id: string, on: boolean) => post<AgentThreadView>(`/api/agent/threads/${id}/plan`, { on }),
  /** Approve of the plan (`propose_plan`): plan mode off, its steps become the todo list. */
  /** What approving the plan passes to the agent: the plan as it reads it, the note the approval starts with, the todos. */
  previewAgentProposal: (id: string) => get<PlanPreview>(`/api/agent/threads/${id}/proposal/preview`),
  approveAgentProposal: (id: string) => post<AgentThreadView>(`/api/agent/threads/${id}/proposal/approve`, {}),
  /** Saves the plan the user wrote or changed (a step may name no file, or a folder); no steps clears it. The next message to the agent carries it. */
  saveAgentProposal: (id: string, proposal: PlanProposal) => put<AgentThreadView>(`/api/agent/threads/${id}/proposal`, proposal),
  /** Queues a message on the thread (#781): it starts when the run ends done, or at once
   * (`started`) when the thread has no run and nothing queued. */
  queueAgentMessage: (id: string, text: string) => post<AgentQueueReply>(`/api/agent/threads/${id}/queued`, { text }),
  /** Drops one queued message. */
  dropQueuedMessage: (id: string, item: number) =>
    request<AgentQueueReply>(`/api/agent/threads/${id}/queued/${item}`, { method: 'DELETE' }),
  /** Starts the first queued message now (a queue kept after a restart, an error or a cancel). */
  sendAgentQueue: (id: string) => post<AgentRunStarted>(`/api/agent/threads/${id}/queued/send`, {}),
  /** Stops the run in progress; `cancelled` is false when the thread has none. */
  cancelAgent: (id: string) => post<{ cancelled: boolean }>(`/api/agent/threads/${id}/cancel`),
  /** "Stop lead and children" (#779): the lead's run, then its working spawned threads. */
  cancelAgentTree: (id: string) => post<{ cancelled: boolean; children: number }>(`/api/agent/threads/${id}/cancel-tree`),
  replaceAgentContext: (id: string, text: string) =>
    put<AgentThreadView>(`/api/agent/threads/${id}/context`, { text }),
  agentThread: (id: string) => get<AgentThreadView>(`/api/agent/threads/${id}`),
  /** Starts a run in the background (`message`, `decision`, `command` or `compact`). */
  startAgent: (id: string, body: AgentStartBody) => post<AgentRunStarted>(`/api/agent/threads/${id}/start`, body),
  previewAgent: (id: string, text: string) =>
    post<PromptPreview>(`/api/agent/threads/${id}/preview`, { text }),
  /** What a new thread on `scope` would get, before Start; no thread is made (#728). */
  previewScope: (scope: string, text = '') => post<PromptPreview>('/api/agent/preview', { scope, text }),
  /** Parts of the thread's system prompt turned off, and files pinned in it (#728). */
  setPromptParts: (id: string, off: string[], pins: string[]) =>
    put<AgentThreadView>(`/api/agent/threads/${id}/prompt-parts`, { off, pins }),
  forkAgent: (id: string, body: AgentForkBody) =>
    post<AgentThreadView>(`/api/agent/threads/${id}/fork`, body),
  addAgentContext: (id: string, text: string) =>
    post<AgentThreadView>(`/api/agent/threads/${id}/context`, { text }),
  agentDiff: (id: string) => get<WorktreeDiff>(`/api/agent/threads/${id}/diff`),
  /** Components and `uses` the thread's worktree added or removed against its base. */
  agentCompare: (id: string) => get<GraphDiff>(`/api/agent/threads/${id}/compare`),
  /** The `@` picker: files best first, the scope's first (the thread's worktree when given). */
  files: (query: string, scope: string, thread?: string) =>
    get<{ files: string[] }>(
      `/api/files?query=${encodeURIComponent(query)}&scope=${encodeURIComponent(scope)}${thread ? `&thread=${encodeURIComponent(thread)}` : ''}`,
    ),
  /** Attaches the files `text` mentions to the next message; send `message` after. */
  attachMentions: (id: string, text: string) => post<MentionsResponse>(`/api/agent/threads/${id}/mentions`, { text }),
  /** `/export`: the thread as Markdown. */
  exportAgent: (id: string): Promise<string> => getText(`/api/agent/threads/${id}/export.md`),
  /** The worktree's `scripts.run.<name>` actions: state and the end of their output. */
  runActions: (id: string) => get<RunActionView[]>(`/api/agent/threads/${id}/run`),
  /** Starts an action, or stops it (SIGTERM, then SIGKILL after 5 s). */
  runAction: (id: string, name: string, action: 'start' | 'stop') =>
    post<RunActionView>(`/api/agent/threads/${id}/run/${encodeURIComponent(name)}`, { action }),
  /** The thread worktree's absolute folder, its `cd` command, and whether the server can open a terminal there (#667). */
  worktreeTerminal: (id: string) => get<WorktreeTerminal>(`/api/agent/threads/${id}/terminal`),
  /** Opens the OS terminal app in the thread's worktree (macOS); the server picks the folder. */
  openTerminal: (id: string) => post<WorktreeTerminal>(`/api/agent/threads/${id}/terminal`),
  /** What "Apply to main checkout" will do; writes nothing. */
  applyPreview: (id: string, method?: ApplyMethod) =>
    get<ApplyPreview>(`/api/agent/threads/${id}/apply${method ? `?method=${method}` : ''}`),
  /** Applies the previewed branch to the main checkout; refused (409) when anything changed or blocks it. */
  applyWorktree: (id: string, body: { method: ApplyMethod; tip: string; target: string; removeWorktree: boolean }) =>
    post<ApplyReply>(`/api/agent/threads/${id}/apply`, body),
  removeAgentWorktree: (id: string, force = false) =>
    post<AgentThreadView>(`/api/agent/threads/${id}/worktree`, { action: 'remove', force }),
  /** `focus`: what the summary must keep in detail (`/compact <focus>`). */
  compactAgent: (id: string, focus?: string) =>
    post<AgentRunResponse>(`/api/agent/threads/${id}/compact`, focus?.trim() ? { focus: focus.trim() } : undefined),
  setAgentSummary: (id: string, summary: string) =>
    put<AgentThreadView>(`/api/agent/threads/${id}/summary`, { summary }),
  handoffAgent: (id: string) => post<AgentThreadView>(`/api/agent/threads/${id}/handoff`),
  requests: (status: ChangeRequest['status'] = 'open') =>
    get<ChangeRequest[]>(`/api/requests?status=${status}`),
  acceptRequest: (id: string) =>
    post<{ request: ChangeRequest; thread: AgentThreadView }>(`/api/requests/${id}/accept`),
  dismissRequest: (id: string) => post<ChangeRequest>(`/api/requests/${id}/dismiss`),
  check: () => get<CheckResponse>('/api/check'),
  /** The check with the `holds` evidence of `component` (all when absent) run on the server. */
  runEvidence: (component?: string) => post<CheckResponse>('/api/check/evidence', { component }),
  heat: () => get<HeatReport>('/api/heat'),
  /** Saved check runs of the last `limit` commits, oldest first. */
  checkHistory: (limit = 20) => get<FindingsTrend>(`/api/check/history?limit=${limit}`),
  /** The page of `connor check --explain <code>`. */
  explainCode: (code: string) => get<CodeExplanation>(`/api/check/explain/${encodeURIComponent(code)}`),
  /** A rule edit of one `.connor.md` as a reviewed diff with a check preview; writes nothing. */
  proposeSpec: (component: string, edits: readonly SpecEdit[]) => post<SpecProposal>('/api/spec/propose', { component, edits }),
  /** Writes the reviewed edit; refused (409) when the file changed since `base`. */
  applySpec: (component: string, edits: readonly SpecEdit[], base: string) => post<SpecApplied>('/api/spec/apply', { component, edits, base }),
  /** Posts a `tracing` JSON-lines trace as is (no JSON wrapper). */
  runtime: (trace: Blob): Promise<RuntimeReport> =>
    request<RuntimeReport>('/api/graph/runtime', {
      method: 'POST',
      headers: { 'content-type': 'application/x-ndjson' },
      body: trace,
    }),
  /** `model` (an API model or a CLI instance `cli:<id>`); absent = the server's model. */
  refreshStale: (components?: string[], model?: AgentModelChoice) =>
    post<RefreshResult>('/api/graph/refresh', { ...(components ? { components } : {}), ...(model ? { model } : {}) }),
  approveFacts: (component: string) =>
    post<FactsApproved>('/api/graph/approve-facts', { component }),
  proposeEdges: (folder: string) =>
    post<InferReply>('/api/graph/infer', { folder }),
  decideInferred: (folder: string, to: string, evidence: string, approve: boolean) =>
    post<OkReply>('/api/graph/inferred', { folder, to, evidence, approve }),
  compare: (base: string) => get<GraphDiff>(`/api/graph/compare?base=${encodeURIComponent(base)}`),
  saveFile: (path: string, text: string, sha: string) =>
    put<FileSaved>('/api/file', { path, text, sha }),
  file: (path: string) => get<FilePreview>(`/api/file?path=${encodeURIComponent(path)}`),
};
