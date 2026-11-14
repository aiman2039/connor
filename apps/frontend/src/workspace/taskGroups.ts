import { threadTitle } from '../agent/agentView.js';
import type { AgentThreadHeader } from '../api/types.js';

/** Where a task stands for the user, as Simple mode's rail groups it. */
export type TaskGroupId = 'needs' | 'working' | 'done' | 'other';

export interface TaskGroup {
  id: TaskGroupId;
  label: string;
  rows: AgentThreadHeader[];
}

const LABELS: Record<TaskGroupId, string> = { needs: 'Needs you', working: 'Working', done: 'Done', other: 'Earlier' };

/** The group of one task: blocked, failed or an interrupted wait need the user. */
export function taskGroup(t: Pick<AgentThreadHeader, 'status' | 'interrupted_wait'>): TaskGroupId {
  if (t.status === 'blocked' || t.status === 'error' || t.interrupted_wait) return 'needs';
  if (t.status === 'working') return 'working';
  if (t.status === 'done') return 'done';
  return 'other';
}

/** The rail's tasks by group (in this order, empty groups left out, each newest first as
 *  listed), and the empty drafts: no title, goal or message, no forks, not open. */
export function groupTasks(threads: readonly AgentThreadHeader[], openId: string | null): { groups: TaskGroup[]; drafts: AgentThreadHeader[] } {
  const parents = new Set(threads.map((t) => t.parent).filter((p): p is string => !!p));
  const draft = (t: AgentThreadHeader) => t.id !== openId && !parents.has(t.id) && taskGroup(t) === 'other' && threadTitle(t) === 'Empty thread';
  const drafts = threads.filter(draft);
  const groups = (['needs', 'working', 'done', 'other'] as const)
    .map((id) => ({ id, label: LABELS[id], rows: threads.filter((t) => !draft(t) && taskGroup(t) === id) }))
    .filter((g) => g.rows.length > 0);
  return { groups, drafts };
}

/** The line under a task's name: what the agent said last, else what the user asked. */
export function taskLine(t: Pick<AgentThreadHeader, 'last_reply' | 'preview'>): string | null {
  return t.last_reply ?? t.preview ?? null;
}
