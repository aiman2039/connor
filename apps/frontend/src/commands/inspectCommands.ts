/** Inspect commands (#263 P1): `/mcp`, `/hooks`, `/spec`, `/components`, `/feedback`,
 * `/goal`, `/rename`. Types, API calls and pure helpers. */

import type { AgentThreadView } from '../api/types.js';

/** One configured MCP server of a thread (GET /api/agent/threads/{id}/mcp). */
export interface McpServerState {
  name: string;
  /** `stopped` = not started yet (servers start with the thread's first run). */
  state: 'running' | 'starting' | 'stopped' | 'failed';
  command: string[];
  /** Why it failed (start error and the end of its stderr). */
  error?: string;
  /** Tools the model sees; empty unless running. */
  tools: string[];
  /** The `tools` allowlist; absent = all tools. */
  allowed?: string[];
}

export interface McpView {
  servers: McpServerState[];
  notes: string[];
}

/** The last run of a hook in the server process. */
export interface HookRun {
  result: 'blocked' | 'context' | 'failed' | 'ok';
  atMs: number;
  text: string;
}

/** One configured hook (GET /api/agent/threads/{id}/hooks). */
export interface HookView {
  folder: string;
  event: string;
  command: string[];
  tools: string[];
  timeoutSecs: number;
  last: HookRun | null;
}

export interface HooksView {
  hooks: HookView[];
  notes: string[];
}

/** One component (GET /api/components). */
export interface ComponentSummary {
  folder: string;
  title: string | null;
  oneLiner: string | null;
  /** Repo-relative path of its `.connor.md`; null when it has none. */
  specFile: string | null;
  /** Findings in its `.connor.jsonc` and `.connor.md` files. */
  fileFindings: number;
}

/** One line of the feedback log. */
export interface FeedbackRecord {
  at_ms: number;
  source: string;
  decision: string;
  subject: unknown;
  scope: string;
  thread_id?: string;
  model?: string;
}

/** GET /api/feedback */
export interface FeedbackSummary {
  /** Newest first. */
  records: FeedbackRecord[];
  total: number;
  skipped: number;
  /** Count per source, then per decision. */
  counts: Record<string, Record<string, number>>;
}

/** What the center pane shows for an inspect command. `nonce` reloads the same view. */
export type InspectView = { kind: 'mcp' | 'hooks' | 'components' | 'feedback'; nonce: number };

/** Records `/feedback` shows. */
export const FEEDBACK_LIMIT = 20;

async function call<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, init);
  if (!res.ok) throw new Error(`${url} failed (${res.status}): ${await res.text()}`);
  return res.json() as Promise<T>;
}

function postJson<T>(url: string, body?: unknown): Promise<T> {
  return call<T>(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body ?? {}) });
}

export const inspectApi = {
  mcp: (thread: string) => call<McpView>(`/api/agent/threads/${thread}/mcp`),
  restartMcp: (thread: string, name: string) => postJson<McpServerState>(`/api/agent/threads/${thread}/mcp/${encodeURIComponent(name)}/restart`),
  hooks: (thread: string) => call<HooksView>(`/api/agent/threads/${thread}/hooks`),
  components: () => call<ComponentSummary[]>('/api/components'),
  feedback: (limit = FEEDBACK_LIMIT) => call<FeedbackSummary>(`/api/feedback?limit=${limit}`),
  setGoal: (thread: string, goal: string) => postJson<AgentThreadView>(`/api/agent/threads/${thread}/goal`, { goal }),
  setTitle: (thread: string, title: string) => postJson<AgentThreadView>(`/api/agent/threads/${thread}/title`, { title }),
};

/** `/mcp` arguments: list, or restart one server. */
export function parseMcpArg(arg: string | undefined): { kind: 'list' } | { kind: 'restart'; name: string } | { kind: 'error'; error: string } {
  const words = (arg ?? '').trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) return { kind: 'list' };
  if (words[0] === 'restart' && words.length === 2) return { kind: 'restart', name: words[1]! };
  return { kind: 'error', error: 'Use /mcp or /mcp restart <name>.' };
}

/** `/spec` arguments: `[component]` or `edit [component]` (the web editor edits in place). */
export function parseSpecArg(arg: string | undefined): { component: string | null } {
  const words = (arg ?? '').trim().split(/\s+/).filter(Boolean);
  if (words[0] === 'edit') words.shift();
  return { component: words[0] ?? null };
}

/** The deepest component folder that holds `scope`; `.` when none does. */
export function holdingComponent(folders: string[], scope: string): string {
  const s = scope.replace(/^\.\/+|\/+$/g, '') || '.';
  const inside = (f: string) => f === '.' || s === f || s.startsWith(`${f}/`);
  return folders.filter(inside).sort((a, b) => (a === '.' ? -1 : b === '.' ? 1 : a.length - b.length)).pop() ?? '.';
}

/** The `.connor.md` to open for `/spec`, or an error for the user. */
export function specTarget(list: ComponentSummary[], scope: string, component: string | null): { file: string; folder: string } | { error: string } {
  const folder = component ? component.replace(/^\.\/+|\/+$/g, '') || '.' : holdingComponent(list.map((c) => c.folder), scope);
  const found = list.find((c) => c.folder === folder);
  if (!found) return { error: `No component \`${folder}\` (no .connor.jsonc there); /components lists them.` };
  if (!found.specFile) return { error: `Component \`${folder}\` has no .connor.md.` };
  return { file: found.specFile, folder };
}

/** `12s ago`, `5m ago`, `3h ago`, `2d ago`. */
export function ago(atMs: number, nowMs: number): string {
  const secs = Math.max(0, Math.floor((nowMs - atMs) / 1000));
  if (secs < 60) return `${secs}s ago`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86_400) return `${Math.floor(secs / 3600)}h ago`;
  return `${Math.floor(secs / 86_400)}d ago`;
}

/** A short line for a feedback record's subject: a command, a path, an edge or a title. */
export function feedbackSubject(subject: unknown, max = 90): string {
  const s = (subject ?? {}) as Record<string, unknown>;
  const text = (key: string) => (typeof s[key] === 'string' ? (s[key] as string) : null);
  let line: string;
  if (Array.isArray(s.argv)) line = `${text('kind') ?? 'command'} ${s.argv.filter((w) => typeof w === 'string').join(' ')}`;
  else if (text('path')) line = `${text('kind') ?? 'write'} ${text('path')}`;
  else if (text('from') && text('to')) line = `${text('from')} → ${text('to')} (${text('label') ?? ''})`;
  else if (text('title')) line = `${text('title')}: ${text('answer') ?? ''}`;
  else line = JSON.stringify(subject);
  line = line.replace(/\s+/g, ' ').trim();
  return line.length > max ? `${line.slice(0, max)}…` : line;
}

/** `allow_once 3 · deny 1` for one source's counts. */
export function countLine(counts: Record<string, number>): string {
  return Object.entries(counts)
    .map(([decision, n]) => `${decision} ${n}`)
    .join(' · ');
}

/** What `/mcp` shows for a state. */
export function mcpStateLabel(state: McpServerState['state']): string {
  return state === 'stopped' ? 'not started (starts with the next run)' : state;
}
