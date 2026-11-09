/** Connor commands (#269): `/requests`, `/check`, `/scope`. Types, API calls and pure helpers. */

import type { ChangeRequest, CheckDiagnostic } from '../api/types.js';

/** One "allow always" approval (GET /api/agent/threads/{id}/grants). */
export interface ScopeGrant {
  kind: 'path' | 'command' | 'unsandboxed' | 'mcp';
  /** The key to revoke it (folder, argv JSON, `["server","tool"]`). */
  value: string;
  label: string;
}

export interface ScopeLink {
  folder: string;
  title: string | null;
  oneLiner: string | null;
}

/** GET /api/agent/threads/{id}/grants */
export interface ScopeView {
  scope: string;
  /** The scope before "allow always" widened it; null = not widened. */
  baseScope: string | null;
  chain: ScopeLink[];
  writable: string[];
  grants: ScopeGrant[];
}

/** One entry of `index` in GET /api/check. */
export interface IndexState {
  indexer: string;
  stale?: boolean;
  rebuilding?: boolean;
  lastError?: string | null;
}

/** GET /api/check?scope=…|component=… */
export interface ComponentCheck {
  component: string;
  diagnostics: CheckDiagnostic[];
  index?: IndexState[];
}

/** What the center pane shows for a Connor command. `nonce` reruns the same view. */
export type ConnorView = { kind: 'requests' } | { kind: 'check'; component?: string; nonce: number } | { kind: 'scope'; nonce: number } | { kind: 'review'; nonce: number };

async function call<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, init);
  if (!res.ok) throw new Error(`${url} failed (${res.status}): ${await res.text()}`);
  return res.json() as Promise<T>;
}

export const connorApi = {
  /** `connor check` (all stages) for the component that holds `scope`, or the named one. */
  check: (scope: string, component?: string) => call<ComponentCheck>(checkUrl(scope, component)),
  grants: (thread: string) => call<ScopeView>(`/api/agent/threads/${thread}/grants`),
  revokeGrant: (thread: string, grant: Pick<ScopeGrant, 'kind' | 'value'>) =>
    call<ScopeView>(`/api/agent/threads/${thread}/grants`, {
      method: 'DELETE',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ kind: grant.kind, value: grant.value }),
    }),
};

/** The `/api/check` URL: a named component wins over the thread's scope. */
export function checkUrl(scope: string, component?: string): string {
  const named = component?.trim();
  return named ? `/api/check?component=${encodeURIComponent(named)}` : `/api/check?scope=${encodeURIComponent(scope)}`;
}

/** `accept abc` → `{ action: 'accept', rest: 'abc' }`; empty → no action. */
export function splitAction(arg: string | undefined): { action: string | null; rest: string } {
  const text = (arg ?? '').trim();
  if (!text) return { action: null, rest: '' };
  const at = text.search(/\s/);
  return at < 0 ? { action: text, rest: '' } : { action: text.slice(0, at), rest: text.slice(at).trim() };
}

/** `file:line` (or just the file when the line is unknown). */
export function findingLocation(d: Pick<CheckDiagnostic, 'file' | 'line'>): string {
  return d.line ? `${d.file}:${d.line}` : d.file;
}

/** A sentence when an index is out of date or rebuilding, else null. */
export function indexNote(index: readonly IndexState[] | undefined): string | null {
  const stale = (index ?? []).filter((i) => i.stale || i.rebuilding).map((i) => i.indexer);
  if (stale.length === 0) return null;
  return `The code index is out of date (${stale.join(', ')}); a rebuild runs in the background, so code findings may lag. Run /check again when it is done.`;
}

/** A grant by its number in the list (1-based), its label, or its value. */
export function pickGrant(grants: readonly ScopeGrant[], item: string): ScopeGrant | null {
  const text = item.trim();
  if (/^\d+$/.test(text)) return grants[Number(text) - 1] ?? null;
  return grants.find((g) => g.label === text || g.value === text) ?? null;
}

/** The first line of a request title. */
export function requestHeadline(request: Pick<ChangeRequest, 'title'>): string {
  return request.title.split('\n', 1)[0] ?? '';
}

/** Moves a list selection by `delta`, clamped to the list. */
export function stepIndex(index: number, delta: number, count: number): number {
  if (count <= 0) return 0;
  return Math.min(Math.max(index + delta, 0), count - 1);
}
