import type { AttentionReport, ThreadAttention } from '../api/types.js';
import { timeAgo } from '../agent/agentView.js';

/** The needs-you states, in the order the rail and the fleet board show them. */
export const ATTENTION_GROUPS = [
  { status: 'blocked', title: 'Needs your OK', hint: 'Waiting for a permission decision' },
  { status: 'error', title: 'Failed', hint: 'The last run ended on a failed model call' },
  { status: 'done', title: 'Done', hint: 'Finished; not opened since' },
  { status: 'working', title: 'Working', hint: 'A run is in progress' },
] as const;

export type AttentionStatus = (typeof ATTENTION_GROUPS)[number]['status'];

export interface AttentionItem {
  id: string;
  label: string;
  /** `5m ago` and the like, from the thread's last activity. */
  age: string;
  parent: string | null;
  /** `stalled 6m` for a working run that sent no event past the server's limit. */
  stalled?: string;
}

/** `stalled 45s`, `stalled 6m`, `stalled 2h` from the server's `stalled_secs`. */
export function stalledText(secs: number): string {
  if (secs < 60) return `stalled ${secs}s`;
  if (secs < 3600) return `stalled ${Math.floor(secs / 60)}m`;
  return `stalled ${Math.floor(secs / 3600)}h`;
}

export interface AttentionGroup {
  status: AttentionStatus;
  title: string;
  hint: string;
  /** The server's count for the state. */
  count: number;
  items: AttentionItem[];
}

/** The attention report as groups: only states with threads, each with its server count
 * and its threads (newest first, as the server sends them), each with its age. */
export function attentionGroups(report: AttentionReport | null, nowMs: number): AttentionGroup[] {
  if (!report) return [];
  const item = (t: ThreadAttention): AttentionItem => ({
    id: t.id,
    label: t.label ?? 'Empty thread',
    age: timeAgo(nowMs, t.last_ms),
    parent: t.parent,
    stalled: t.stalled_secs ? stalledText(t.stalled_secs) : undefined,
  });
  return ATTENTION_GROUPS.map((g) => ({
    ...g,
    count: report[g.status],
    items: report.threads.filter((t) => t.status === g.status).map(item),
  })).filter((g) => g.count > 0 || g.items.length > 0);
}
