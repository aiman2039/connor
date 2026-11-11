/** Review group (#263 P2): `/review` and `/bisect`. Types, API calls and pure helpers. */

import { post } from '../api/http.js';
import type { CheckDiagnostic, ReviewItem, ReviewItemStatus } from '../api/types.js';

/** The empty-diff refusal of `/review` ("nothing to review: no changes against …") as a
 * plain sentence; null for any other error. */
export function nothingToReview(error: string): string | null {
  const m = /nothing to review: no changes against ([^"}]+)/.exec(error);
  if (!m) return null;
  const what = m[1]!.trim().replace(/^branch (\S+) vs its base (\S+)$/, 'branch $1 and its base $2');
  return `No changes yet: nothing differs between ${what}.`;
}

export type Severity = 'high' | 'medium' | 'low';

/** One model finding (POST /api/agent/threads/{id}/review). */
export interface ReviewFinding {
  file: string;
  line: number | null;
  severity: Severity;
  title: string;
  detail: string;
  suggestion: string | null;
}

export interface SkippedFile {
  path: string;
  bytes: number;
  reason: string;
}

/** POST /api/agent/threads/{id}/review */
export interface ReviewReport {
  label: string;
  base: string;
  files: string[];
  skipped: SkippedFile[];
  components: string[];
  check: CheckDiagnostic[];
  findings: ReviewFinding[];
  /** The `[context]` note "Send to agent" adds. */
  contextNote: string;
}

/** What the Review view shows. */
export type ReviewState = { status: 'running'; label: string } | { status: 'done'; report: ReviewReport } | { status: 'error'; error: string };

/** `/bisect` in the web: open the Queue tab for a thread; `request` asks the model for items. */
export interface QueueRequest {
  threadId: string;
  scope: string;
  goal: string;
  request?: string;
}

export const reviewApi = {
  review: (thread: string, base?: string): Promise<ReviewReport> => post<ReviewReport>(`/api/agent/threads/${thread}/review`, base ? { base } : {}),
};

const RANK: Record<Severity, number> = { high: 0, medium: 1, low: 2 };

/** `high` → 0 … `low` → 2; anything else sorts as `medium`. */
export function severityRank(severity: string): number {
  return RANK[severity as Severity] ?? RANK.medium;
}

/** Findings grouped by file: files with the most severe finding first, then by name; lines in order. */
export function groupFindings(findings: readonly ReviewFinding[]): { file: string; findings: ReviewFinding[] }[] {
  const groups = new Map<string, ReviewFinding[]>();
  for (const f of findings) groups.set(f.file, [...(groups.get(f.file) ?? []), f]);
  const sorted = [...groups.entries()].map(([file, list]) => ({
    file,
    findings: [...list].sort((a, b) => severityRank(a.severity) - severityRank(b.severity) || (a.line ?? 0) - (b.line ?? 0)),
  }));
  const worst = (g: { findings: ReviewFinding[] }) => Math.min(...g.findings.map((f) => severityRank(f.severity)));
  return sorted.sort((a, b) => worst(a) - worst(b) || a.file.localeCompare(b.file));
}

/** `2 high · 1 low`; empty when there are none. */
export function severityCounts(findings: readonly ReviewFinding[]): string {
  return (['high', 'medium', 'low'] as const)
    .map((s) => [s, findings.filter((f) => f.severity === s).length] as const)
    .filter(([, n]) => n > 0)
    .map(([s, n]) => `${n} ${s}`)
    .join(' · ');
}

/** `/review [base]`: `send` adds the last review as context; any other word is a git rev. */
export function parseReviewArg(arg: string | undefined): { kind: 'run'; base?: string } | { kind: 'send' } {
  const text = (arg ?? '').trim();
  if (text === 'send') return { kind: 'send' };
  return text ? { kind: 'run', base: text } : { kind: 'run' };
}

/**
 * `/bisect [request]` → what to open. The terminal's `answer`/`split`/`submit` act in the
 * Queue tab here, so they only open it (with a note).
 */
export function bisectRequest(arg: string | undefined, threadId: string, scope: string, goal: string): { queue: QueueRequest; note?: string } {
  const text = (arg ?? '').trim();
  const word = text.split(/\s+/, 1)[0] ?? '';
  const queue = { threadId, scope, goal };
  if (['answer', 'split', 'submit', 'reopen'].includes(word)) {
    return { queue, note: 'Answer, split, submit and reopen items in the Queue tab.' };
  }
  return { queue: text ? { ...queue, request: text } : queue };
}

/** The status word and CSS class of an item. */
export function itemStatus(item: ReviewItem): ReviewItemStatus {
  switch (item.state.kind) {
    case 'open':
      return 'unanswered';
    case 'drafted':
      return item.state.revised ? 'edited' : 'answered';
    case 'locked':
      return 'locked';
  }
}

/** The item's staged or submitted answer; empty when it has none. */
export function itemAnswer(item: ReviewItem): string {
  return item.state.kind === 'open' ? '' : item.state.answer;
}

/** True when the batch has a staged answer that is not submitted yet. */
export function queueAskableItems(items: readonly ReviewItem[]): boolean {
  return items.some((item) => item.state.kind === 'drafted');
}

/** What `/bisect` asks the model for: the request, else the goal when the queue is empty. */
export function queueAsk(queue: QueueRequest, queueLength: number, scopeLabel: string): string | null {
  if (queue.request?.trim()) return queue.request.trim();
  if (queueLength > 0) return null;
  return queue.goal.trim() || `Review the next steps in ${scopeLabel}`;
}
