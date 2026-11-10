import type { EdgeMark, FlowEdge } from '../api/types.js';

/** The marks in display order, with their names. */
export const MARKS: readonly { mark: EdgeMark; label: string; hint: string }[] = [
  { mark: 'declared', label: 'declared', hint: 'a `uses` line or a flow step in a .connor.md' },
  { mark: 'code', label: 'in code', hint: 'a resolved (SCIP) reference, or an HTTP call to a route' },
  { mark: 'runtime', label: 'seen at runtime', hint: 'an edge of the imported runtime trace' },
];

/** Where the marks of one edge disagree. */
export type MarkGap = 'undeclared' | 'no-code';

export const GAP_TEXT: Record<MarkGap, string> = {
  undeclared: 'in code, not declared',
  'no-code': 'declared, never in code',
};

/** The gap between `declared` and `in code`, or null when they agree. */
export function markGap(marks: ReadonlySet<EdgeMark>): MarkGap | null {
  if (marks.has('code') && !marks.has('declared')) return 'undeclared';
  if (marks.has('declared') && !marks.has('code')) return 'no-code';
  return null;
}

/** The union of the edges' marks; `runtime` added when the trace saw the pair. */
export function unionMarks(edges: readonly Pick<FlowEdge, 'marks'>[], runtime = false): Set<EdgeMark> {
  const out = new Set<EdgeMark>(edges.flatMap((e) => e.marks ?? []));
  if (runtime) out.add('runtime');
  return out;
}

/** The marks of the edges from `from` to `to` (containment and proposals have none). */
export function pairMarks(edges: readonly Pick<FlowEdge, 'from' | 'to' | 'marks'>[], from: string, to: string, runtime: boolean): Set<EdgeMark> {
  return unionMarks(
    edges.filter((e) => e.from === from && e.to === to),
    runtime,
  );
}

/** `from→to` of every pair seen in a runtime trace. */
export function runtimePairs(seen: readonly { from: string; to: string }[] | null): Set<string> {
  return new Set((seen ?? []).map((r) => `${r.from}→${r.to}`));
}

/** How a code edge shows its marks: a dash for the gap, a color when seen at runtime. */
export type MarkKey = 'agree' | MarkGap | 'runtime';

/** One table for the edges and the legend. Never red: the marks are not findings, so the
 *  chart still follows `connor check`. */
export const MARK_STYLE: Record<MarkKey, { color: string; dash?: string; label: string }> = {
  agree: { color: 'var(--edge-idle)', label: 'declared and in code' },
  undeclared: { color: 'var(--edge-idle)', dash: '1 3', label: GAP_TEXT.undeclared },
  'no-code': { color: 'var(--edge-idle)', dash: '2 4', label: GAP_TEXT['no-code'] },
  runtime: { color: 'var(--runtime)', label: 'also seen at runtime' },
};

/** The legend keys of one edge's marks; none for an edge with no marks (other modes). */
export function markKeys(marks: ReadonlySet<EdgeMark>): MarkKey[] {
  const keys: MarkKey[] = [];
  if (marks.has('declared') || marks.has('code')) keys.push(markGap(marks) ?? 'agree');
  if (marks.has('runtime')) keys.push('runtime');
  return keys;
}
