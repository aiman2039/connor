import { get, getText, post, put, request } from './http.js';
import type {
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
  AgentForkBody,
  AgentModelChoice,
  AgentModels,
  ChangeRequest,
  MentionsResponse,
  WorktreeDiff,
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
  TurnGateView,
  UsageLogEntry,
  UsageReport,
} from './types.js';

export const api = {
  health: () =>
    get<{ ok: boolean; workspaceRoot: string; model: { ok: boolean; detail: string; lastCall?: 'ok' | 'failed'; lastError?: string }; turnGate?: TurnGateView }>('/api/health'),
  graph: (mode: GraphMode = 'components') =>
    get<GraphResponse>(`/api/graph?mode=${mode}`),
  trace: (from: string, mode: GraphMode = 'functions') =>
    get<TraceResult>(`/api/graph/trace?mode=${mode}&from=${encodeURIComponent(from)}`),
  exportArchify: (mode: GraphMode) => get<unknown>(`/api/graph/export?mode=${mode}`),
  layout: (mode: GraphMode) =>
    get<{ mode: GraphMode; positions: Record<string, { x: number; y: number }> }>(
      `/api/graph/layout?mode=${mode}`,
    ),
  saveLayout: (mode: GraphMode, positions: Record<string, [number, number]>, replace = false) =>
    post<{ ok: boolean }>(`/api/graph/layout?mode=${mode}`, { positions, replace }),
  /** Chart search: folders, files and symbols matching `query`. */
  search: (query: string) => get<RepoSearch>(`/api/search?query=${encodeURIComponent(query)}`),
  explore: (path: string) =>
    get<ExploredLevel>(`/api/explore?path=${encodeURIComponent(path)}`),
  compile: (goal: string, scopeFolder: string, config: HarnessConfig) =>
    post<{ prompt: string; injectedAgentsFiles: string[] }>('/api/compile', { goal, scopeFolder, config }),
  generate: (goal: string, scopeFolder: string, config: HarnessConfig) =>
    post<GraphResponse>('/api/generate', { goal, scopeFolder, config }),
  expand: (goal: string, config: HarnessConfig, node: FlowNode) =>
    post<{ nodes: FlowNode[]; source: string; warning?: string }>('/api/expand', { goal, config, node }),
  revise: (goal: string, config: HarnessConfig, node: FlowNode, comments: string[]) =>
    post<{
      node: Pick<FlowNode, 'title' | 'oneLiner' | 'paragraph' | 'spec'>;
      /** The model's statements, written only when the user accepts them. */
      statements?: StatementProposal | null;
      source: string;
      warning?: string;
    }>(
      '/api/revise',
      { goal, config, node, comments },
    ),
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
    post<{ written: boolean }>('/api/graph/statements', { folder, statements, ...(purpose ? { purpose } : {}) }),
  queueWiden: (threadId: string, target: string) =>
    post<ThreadQueue>(`/api/agent/threads/${threadId}/queue/widen`, { target }),
  usage: () =>
    get<{ totals: Record<string, number>; logs: UsageLogEntry[]; threads?: UsageReport }>('/api/usage'),
  agentThreads: () => get<AgentThreadHeader[]>('/api/agent/threads'),
  markAgentThreadSeen: (id: string) => post<{ ok: boolean }>(`/api/agent/threads/${id}/seen`, {}),
  notifySettings: () => get<NotifySettings>('/api/agent/notify'),
  createAgentThread: (scope: string, goal: string, model?: AgentModelChoice) =>
    post<AgentThreadView>('/api/agent/threads', { scope, goal, ...(model ?? {}) }),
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
  /** The catalog with the repo root's custom commands merged (`setupApi.catalog` for a thread). */
  setAgentModel: (id: string, model: AgentModelChoice) =>
    post<AgentThreadView>(`/api/agent/threads/${id}/model`, model),
  setAgentEffort: (id: string, effort: string) => post<AgentThreadView>(`/api/agent/threads/${id}/effort`, { effort }),
  agentStatus: (id: string) => get<ThreadStatus>(`/api/agent/threads/${id}/status`),
  /** `/plan`: plan mode on or off for the thread's next calls. */
  setAgentPlan: (id: string, on: boolean) => post<AgentThreadView>(`/api/agent/threads/${id}/plan`, { on }),
  /** Stops the run in progress; `cancelled` is false when the thread has none. */
  cancelAgent: (id: string) => post<{ cancelled: boolean }>(`/api/agent/threads/${id}/cancel`),
  replaceAgentContext: (id: string, text: string) =>
    put<AgentThreadView>(`/api/agent/threads/${id}/context`, { text }),
  agentThread: (id: string) => get<AgentThreadView>(`/api/agent/threads/${id}`),
  /** Starts a run in the background (`message`, `decision`, `command` or `compact`). */
  startAgent: (id: string, body: AgentStartBody) => post<AgentRunStarted>(`/api/agent/threads/${id}/start`, body),
  previewAgent: (id: string, text: string) =>
    post<PromptPreview>(`/api/agent/threads/${id}/preview`, { text }),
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
  refreshStale: (components?: string[]) =>
    post<RefreshResult>('/api/graph/refresh', components ? { components } : {}),
  approveFacts: (component: string) =>
    post<{ ok: boolean; component: string; factsHash: string; changes: string | null }>('/api/graph/approve-facts', { component }),
  proposeEdges: (folder: string) =>
    post<{ added: number; rejected: { errors: string[] }[] }>('/api/graph/infer', { folder }),
  decideInferred: (folder: string, to: string, evidence: string, approve: boolean) =>
    post<{ ok: boolean }>('/api/graph/inferred', { folder, to, evidence, approve }),
  compare: (base: string) => get<GraphDiff>(`/api/graph/compare?base=${encodeURIComponent(base)}`),
  saveFile: (path: string, text: string, sha: string) =>
    put<{ sha: string }>('/api/file', { path, text, sha }),
  file: (path: string) => get<FilePreview>(`/api/file?path=${encodeURIComponent(path)}`),
};
