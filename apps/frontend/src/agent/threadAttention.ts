import type { AgentThreadHeader, NotifySettings } from '../api/types.js';
import { threadTitle } from './agentView.js';

/** A status that means the thread needs the user. */
const needsUser = (t: AgentThreadHeader) => t.status === 'blocked' || t.status === 'done' || t.status === 'error';

/** How many threads wait for the user (blocked, or finished or failed and unseen). */
export function attentionCount(threads: AgentThreadHeader[]): number {
  return threads.filter(needsUser).length;
}

/** Threads that started needing the user since `prev`. The first list has none. */
export function newlyNeedingUser(prev: AgentThreadHeader[], next: AgentThreadHeader[]): AgentThreadHeader[] {
  if (prev.length === 0) return [];
  const before = new Map(prev.map((t) => [t.id, t.status]));
  return next.filter((t) => needsUser(t) && before.get(t.id) !== t.status);
}

/** Tab title with the waiting count while the tab is hidden; `base` otherwise. */
export function attentionTitle(base: string, count: number, hidden: boolean): string {
  return hidden && count > 0 ? `(${count}) ${base}` : base;
}

/** The line a browser notification shows for one thread. */
export function attentionBody(thread: AgentThreadHeader): string {
  const failed = thread.rate_limit ? 'hit a rate limit' : 'failed';
  const what = thread.status === 'blocked' ? 'needs your approval' : thread.status === 'error' ? failed : 'finished';
  return `${threadTitle(thread)} ${what}`;
}

/** The threads to notify about: a kind that is on, and not the open thread while the tab
 * shows it (`hidden` = the tab is in the background). */
export function toNotify(
  fresh: AgentThreadHeader[],
  context: { openId: string | null; hidden: boolean; settings: NotifySettings | null },
): AgentThreadHeader[] {
  const { settings } = context;
  if (!settings) return [];
  const on = (t: AgentThreadHeader) => (t.status === 'blocked' ? settings.blocked : settings.done);
  return fresh.filter((t) => on(t) && (context.hidden || t.id !== context.openId));
}
