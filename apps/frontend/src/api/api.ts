import type { RefreshResult } from '../chart/chartView.js';
import type { ImageBody } from '../agent/imageAttach.js';
import { withCustom } from '../commands/setupCommands.js';
import type {
  AgentDecision,
  CheckResponse,
  FilePreview,
  GraphDiff,
  HeatReport,
  RuntimeReport,
  AgentRunResponse,
  AgentThreadHeader,
  AgentThreadView,
  AgentForkBody,
  AgentModelChoice,
  AgentModels,
  ChangeRequest,
  CommandCatalog,
  MentionsResponse,
  WorktreeDiff,
  PromptPreview,
  RepoSearch,
  ConnectedProvider,
  ExploredLevel,
  FlowNode,
  GraphMode,
  GraphResponse,
  HarnessConfig,
  ModelDescriptor,
  PendingBrowserOAuth,
  PendingDeviceOAuth,
  ScopedThread,
  ThreadStatus,
  TraceResult,
  UsageLogEntry,
} from './types.js';

async function post<T>(url: string, body?: unknown): Promise<T> {
  const res = await fetch(url, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: body ? JSON.stringify(body) : '{}',
  });
  if (!res.ok) throw new Error(`${url} failed (${res.status}): ${await res.text()}`);
  return res.json() as Promise<T>;
}

async function put<T>(url: string, body: unknown): Promise<T> {
  const res = await fetch(url, {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  if (!res.ok) throw new Error(`${url} failed (${res.status}): ${await res.text()}`);
  return res.json() as Promise<T>;
}

async function get<T>(url: string): Promise<T> {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url} failed (${res.status}): ${await res.text()}`);
  return res.json() as Promise<T>;
}

export const api = {
  health: () =>
    get<{ ok: boolean; workspaceRoot: string; model: { ok: boolean; detail: string; lastCall?: 'ok' | 'failed'; lastError?: string } }>('/api/health'),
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
    post<{ node: Pick<FlowNode, 'title' | 'oneLiner' | 'paragraph' | 'spec'>; source: string; warning?: string }>(
      '/api/revise',
      { goal, config, node, comments },
    ),
  threads: () => get<ScopedThread[]>('/api/threads'),
  createThread: (title: string, scopeFolder: string, goal: string) =>
    post<ScopedThread>('/api/threads', { title, scopeFolder, goal }),
  chatTurn: (threadId: string, message: string, config: HarnessConfig, targetWritePath?: string) =>
    post<ScopedThread>(`/api/threads/${threadId}/chat`, { message, config, targetWritePath }),
  approveWrite: (threadId: string, decision: 'allow_once' | 'widen_scope' | 'deny') =>
    post<ScopedThread>(`/api/threads/${threadId}/approve-write`, { decision }),
  stageBisect: (
    threadId: string,
    payload: {
      itemId: string;
      draftAnswer?: string;
      comment?: string;
      locked?: boolean;
      activeItemIndex?: number;
    },
  ) => post<ScopedThread>(`/api/threads/${threadId}/bisect/stage`, payload),
  expandBisect: (threadId: string, itemId: string, config: HarnessConfig, question?: string) =>
    post<ScopedThread>(`/api/threads/${threadId}/bisect/expand`, { itemId, config, question }),
  submitBisect: (threadId: string) => post<ScopedThread>(`/api/threads/${threadId}/bisect/submit`),
  providers: () => get<ConnectedProvider[]>('/api/providers'),
  connectApiKey: (provider: string, apiKey: string, endpoint?: string) =>
    post<ConnectedProvider>('/api/providers/api-key', { provider, apiKey, endpoint }),
  startBrowserOAuth: (provider: string) =>
    post<PendingBrowserOAuth>('/api/providers/oauth/browser/start', { provider }),
  completeBrowserOAuth: (sessionId: string, code: string, clientId?: string) =>
    post<ConnectedProvider>('/api/providers/oauth/browser/complete', { sessionId, code, clientId }),
  startDeviceOAuth: (provider: string) =>
    post<PendingDeviceOAuth>('/api/providers/oauth/device/start', { provider }),
  pollDeviceOAuth: (sessionId: string) =>
    post<{ status: 'pending' | 'authorized'; connection?: ConnectedProvider }>(
      '/api/providers/oauth/device/poll',
      { sessionId },
    ),
  models: () => get<{ models: ModelDescriptor[] }>('/api/models'),
  usage: () =>
    get<{ totals: Record<string, number>; logs: UsageLogEntry[] }>('/api/usage'),
  agentThreads: () => get<AgentThreadHeader[]>('/api/agent/threads'),
  createAgentThread: (scope: string, goal: string, model?: AgentModelChoice) =>
    post<AgentThreadView>('/api/agent/threads', { scope, goal, ...(model ?? {}) }),
  agentModels: () => get<AgentModels>('/api/agent/models'),
  /** The catalog with the repo root's custom commands merged (`setupApi.catalog` for a thread). */
  commands: () => get<CommandCatalog>('/api/commands').then(withCustom),
  setAgentModel: (id: string, model: AgentModelChoice) =>
    post<AgentThreadView>(`/api/agent/threads/${id}/model`, model),
  setAgentEffort: (id: string, effort: string) => post<AgentThreadView>(`/api/agent/threads/${id}/effort`, { effort }),
  agentStatus: (id: string) => get<ThreadStatus>(`/api/agent/threads/${id}/status`),
  /** `/plan`: plan mode on or off for the thread's next calls. */
  setAgentPlan: (id: string, on: boolean) => post<AgentThreadView>(`/api/agent/threads/${id}/plan`, { on }),
  /** `!cmd`: run argv through the agent's command gate; `end` is `paused` when it needs approval. */
  runAgentCommand: (id: string, argv: string[]) => post<AgentRunResponse>(`/api/agent/threads/${id}/command`, { argv }),
  replaceAgentContext: (id: string, text: string) =>
    put<AgentThreadView>(`/api/agent/threads/${id}/context`, { text }),
  agentThread: (id: string) => get<AgentThreadView>(`/api/agent/threads/${id}`),
  /** `images`: pasted or dropped images sent with the text (base64, see `imageBodies`). */
  sendAgentMessage: (id: string, text: string, images: ImageBody[] = []) =>
    post<AgentRunResponse>(`/api/agent/threads/${id}/messages`, images.length ? { text, images } : { text }),
  previewAgent: (id: string, text: string) =>
    post<PromptPreview>(`/api/agent/threads/${id}/preview`, { text }),
  forkAgent: (id: string, body: AgentForkBody) =>
    post<AgentThreadView>(`/api/agent/threads/${id}/fork`, body),
  addAgentContext: (id: string, text: string) =>
    post<AgentThreadView>(`/api/agent/threads/${id}/context`, { text }),
  agentDiff: (id: string) => get<WorktreeDiff>(`/api/agent/threads/${id}/diff`),
  /** The `@` picker: files best first, the scope's first (the thread's worktree when given). */
  files: (query: string, scope: string, thread?: string) =>
    get<{ files: string[] }>(
      `/api/files?query=${encodeURIComponent(query)}&scope=${encodeURIComponent(scope)}${thread ? `&thread=${encodeURIComponent(thread)}` : ''}`,
    ),
  /** Attaches the files `text` mentions to the next message; send `message` after. */
  attachMentions: (id: string, text: string) => post<MentionsResponse>(`/api/agent/threads/${id}/mentions`, { text }),
  /** `/export`: the thread as Markdown. */
  exportAgent: async (id: string): Promise<string> => {
    const url = `/api/agent/threads/${id}/export.md`;
    const res = await fetch(url);
    if (!res.ok) throw new Error(`${url} failed (${res.status}): ${await res.text()}`);
    return res.text();
  },
  removeAgentWorktree: (id: string, force = false) =>
    post<AgentThreadView>(`/api/agent/threads/${id}/worktree`, { action: 'remove', force }),
  /** `focus`: what the summary must keep in detail (`/compact <focus>`). */
  compactAgent: (id: string, focus?: string) =>
    post<AgentRunResponse>(`/api/agent/threads/${id}/compact`, focus?.trim() ? { focus: focus.trim() } : undefined),
  setAgentSummary: (id: string, summary: string) =>
    put<AgentThreadView>(`/api/agent/threads/${id}/summary`, { summary }),
  handoffAgent: (id: string) => post<AgentThreadView>(`/api/agent/threads/${id}/handoff`),
  decideAgent: (id: string, decision: AgentDecision) =>
    post<AgentRunResponse>(`/api/agent/threads/${id}/decision`, { decision }),
  requests: (status: ChangeRequest['status'] = 'open') =>
    get<ChangeRequest[]>(`/api/requests?status=${status}`),
  acceptRequest: (id: string) =>
    post<{ request: ChangeRequest; thread: AgentThreadView }>(`/api/requests/${id}/accept`),
  dismissRequest: (id: string) => post<ChangeRequest>(`/api/requests/${id}/dismiss`),
  check: () => get<CheckResponse>('/api/check'),
  heat: () => get<HeatReport>('/api/heat'),
  /** Posts a `tracing` JSON-lines trace as is (no JSON wrapper). */
  runtime: async (trace: Blob): Promise<RuntimeReport> => {
    const res = await fetch('/api/graph/runtime', {
      method: 'POST',
      headers: { 'content-type': 'application/x-ndjson' },
      body: trace,
    });
    if (!res.ok) throw new Error(`/api/graph/runtime failed (${res.status}): ${await res.text()}`);
    return res.json() as Promise<RuntimeReport>;
  },
  refreshStale: (components?: string[]) =>
    post<RefreshResult>('/api/graph/refresh', components ? { components } : {}),
  approveFacts: (component: string) =>
    post<{ ok: boolean; component: string; factsHash: string }>('/api/graph/approve-facts', { component }),
  proposeEdges: (folder: string) =>
    post<{ added: number; rejected: { errors: string[] }[] }>('/api/graph/infer', { folder }),
  decideInferred: (folder: string, to: string, evidence: string, approve: boolean) =>
    post<{ ok: boolean }>('/api/graph/inferred', { folder, to, evidence, approve }),
  compare: (base: string) => get<GraphDiff>(`/api/graph/compare?base=${encodeURIComponent(base)}`),
  saveFile: (path: string, text: string, sha: string) =>
    put<{ sha: string }>('/api/file', { path, text, sha }),
  file: (path: string) => get<FilePreview>(`/api/file?path=${encodeURIComponent(path)}`),
};
