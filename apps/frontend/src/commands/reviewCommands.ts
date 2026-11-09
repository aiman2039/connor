/** Review group (#263 P2): `/review` and `/bisect`. Types, API calls and pure helpers. */

import type { CheckDiagnostic } from '../api/types.js';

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

/** `/bisect` in the web: open the Queue tab for a scope; `request` asks the model for items. */
export interface QueueRequest {
  scope: string;
  goal: string;
  request?: string;
}

export const reviewApi = {
  review: async (thread: string, base?: string): Promise<ReviewReport> => {
    const url = `/api/agent/threads/${thread}/review`;
    const res = await fetch(url, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(base ? { base } : {}),
    });
    if (!res.ok) throw new Error(`${url} failed (${res.status}): ${await res.text()}`);
    return res.json() as Promise<ReviewReport>;
  },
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
export function bisectRequest(arg: string | undefined, scope: string, goal: string): { queue: QueueRequest; note?: string } {
  const text = (arg ?? '').trim();
  const word = text.split(/\s+/, 1)[0] ?? '';
  if (['answer', 'split', 'submit'].includes(word)) {
    return { queue: { scope, goal }, note: 'Answer, split and submit items in the Queue tab.' };
  }
  return { queue: text ? { scope, goal, request: text } : { scope, goal } };
}

/** What `/bisect` asks the model for: the request, else the goal when the queue is empty. */
export function queueAsk(queue: QueueRequest, queueLength: number, scopeLabel: string): string | null {
  if (queue.request?.trim()) return queue.request.trim();
  if (queueLength > 0) return null;
  return queue.goal.trim() || `Review the next steps in ${scopeLabel}`;
}
