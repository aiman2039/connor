/** Account commands (#263 P2): `/providers`, `/login`, `/logout`, `/archive`, `/delete`.
 * Types, API calls and pure helpers. A `/login` key goes to the server once and is never
 * read back: no response holds it. */

import { get, post, del } from '../api/http.js';
import type { AgentModelChoice, AgentThreadHeader } from '../api/types.js';

/** One provider (GET /api/agent/providers). Never holds the key. */
export interface ProviderView {
  /** `openrouter`, or a named API instance `openrouter:work`. */
  provider: string;
  /** The environment variable read for the key; empty for an instance without `keyEnv`. */
  keyVar: string;
  /** A named instance's `baseUrl` from the providers file; absent: the provider's own. */
  baseUrl?: string;
  /** The variable is set in the server's environment. */
  envKey: boolean;
  /** A `/login` key for this server process (memory only). */
  sessionKey: boolean;
  /** A client for this provider can be built now. */
  available: boolean;
  /** Curated model ids. */
  models: string[];
  /** The server's default model is on this provider. */
  isDefault: boolean;
  /** A named instance's display name. */
  displayName?: string;
}

export interface ProvidersView {
  providers: ProviderView[];
  default: AgentModelChoice | null;
  /** What happens to a `/login` key. */
  note: string;
}

/** POST /api/agent/threads/{id}/delete */
export interface DeletedThread {
  id: string;
  /** Delegated threads deleted with it. */
  children: string[];
  /** The removed worktree folder. */
  worktree: string | null;
  /** The kept branch. */
  branch: string | null;
  notice: string;
}

/** Why `/login --device` is not offered. */
export const DEVICE_NOTE = 'Device sign-in is not offered: the OpenAI device flow gives a ChatGPT token for another endpoint, not an API key. Use /login openai and paste an API key.';

/** The providers Connor knows. */
export const PROVIDERS = ['anthropic', 'openai', 'openrouter'] as const;

export const accountApi = {
  providers: () => get<ProvidersView>('/api/agent/providers'),
  /** The key goes in the body only; the answer never contains it. */
  setKey: (provider: string, key: string) => post<ProvidersView>(`/api/agent/providers/${encodeURIComponent(provider)}/key`, { key }),
  clearKey: (provider: string) => del<ProvidersView>(`/api/agent/providers/${encodeURIComponent(provider)}/key`),
  archive: (thread: string, archived: boolean) => post<AgentThreadHeader>(`/api/agent/threads/${thread}/archive`, { archived }),
  deleteThread: (thread: string, force: boolean) => post<DeletedThread>(`/api/agent/threads/${thread}/delete`, { force }),
};

/** `anthropic`, `openai`, `openrouter`, or a named API instance `<provider>:<id>`
 * (`openrouter:work`, from the server's providers file). */
export function isProviderName(name: string): boolean {
  const [head = '', id, ...more] = name.split(':');
  const known = (PROVIDERS as readonly string[]).includes(head);
  return known && more.length === 0 && (id === undefined || /^[a-z0-9_-]+$/.test(id));
}

/** `/login <provider>` and `/logout <provider>`: a known provider name or API instance. */
export function parseProviderArg(arg: string | undefined): { provider: string } | { error: string } {
  const words = (arg ?? '').trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (words.includes('--device')) return { error: DEVICE_NOTE };
  const name = words[0] ?? '';
  if (words.length === 1 && isProviderName(name)) return { provider: name };
  return { error: `Unknown provider \`${words.join(' ') || '(none)'}\`; use ${PROVIDERS.join(', ')} or an API instance <provider>:<id>.` };
}

export type ArchiveAction = 'on' | 'off' | 'show' | 'hide';

/** `/archive [off|show|hide]`. */
export function parseArchiveArg(arg: string | undefined): { action: ArchiveAction } | { error: string } {
  const word = (arg ?? '').trim();
  if (word === '') return { action: 'on' };
  if (word === 'off' || word === 'show' || word === 'hide') return { action: word };
  return { error: `Unknown \`/archive ${word}\`; use /archive, /archive off, /archive show or /archive hide.` };
}

/** `/delete [--force]`. */
export function parseDeleteArg(arg: string | undefined): { force: boolean } | { error: string } {
  const word = (arg ?? '').trim();
  if (word === '') return { force: false };
  if (word === '--force') return { force: true };
  return { error: `Unknown \`/delete ${word}\`; use /delete or /delete --force.` };
}

/** Where a provider's key comes from, in words. */
export function keySource(p: ProviderView): string {
  if (p.sessionKey) return p.envKey ? `/login key (replaces ${p.keyVar})` : '/login key';
  if (p.envKey) return `${p.keyVar} (environment)`;
  if (p.available) return 'configured client';
  return 'no key';
}

/** What `/logout` says once the server forgot the key. */
export function logoutNote(provider: string, had: boolean, after: ProvidersView): string {
  const p = after.providers.find((x) => x.provider === provider);
  const env = p?.envKey ? ` ${p.keyVar} from the server's environment is still used; it cannot be cleared here.` : '';
  if (had) return `${provider}: /login key forgotten.${env || ` ${provider} has no key now.`}`;
  return env ? `${provider} has no /login key.${env}` : `${provider} has no key to forget.`;
}

/** Threads for pickers: archived ones only when shown, and the open one always. */
export function visibleThreads(threads: readonly AgentThreadHeader[], showArchived: boolean, openId: string | null): AgentThreadHeader[] {
  return threads.filter((t) => showArchived || !t.archived || t.id === openId);
}

/** The `/delete` confirm text. The main thread says so. */
export function deleteConfirmText(input: { title: string; isMain: boolean; worktree: { path: string; branch: string } | null; force: boolean }): string {
  const { title, isMain, worktree, force } = input;
  const parts = [isMain ? `This is your main thread (“${title}”). Delete it anyway?` : `Delete thread “${title}”?`, 'The thread log is deleted; this cannot be undone.'];
  if (worktree) {
    parts.push(`Its worktree folder is removed${force ? ' with any uncommitted changes' : ''}; branch ${worktree.branch} is kept.`);
  }
  return parts.join(' ');
}
