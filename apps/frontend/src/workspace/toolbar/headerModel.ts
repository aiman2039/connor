import type { AgentThreadHeader, EdgeMark, FlowEdge } from '../../api/types.js';

/** The `Show edges` toggles, in order: each hides the edges known only from that source. */
export const SHOW_MARKS: readonly { mark: EdgeMark; label: string; title: string }[] = [
  { mark: 'declared', label: 'Declared', title: 'Edges a `uses` line or a flow step declares' },
  { mark: 'code', label: 'In code', title: 'Edges found in the code (SCIP references, HTTP calls to routes)' },
  { mark: 'runtime', label: 'Runtime', title: 'Edges seen in an imported runtime trace' },
];

export const ALL_MARKS: ReadonlySet<EdgeMark> = new Set(SHOW_MARKS.map((m) => m.mark));

/** `shown` with `mark` switched. */
export function toggleMark(shown: ReadonlySet<EdgeMark>, mark: EdgeMark): Set<EdgeMark> {
  const next = new Set(shown);
  if (next.has(mark)) next.delete(mark);
  else next.add(mark);
  return next;
}

type Pair = { from: string; to: string };

/** Pairs of visible cards with an edge (code, declared or runtime only), and those not
 *  in spec: in code or seen at runtime, but not declared. */
export function markedPairs(
  cards: ReadonlySet<string>,
  edges: readonly Pick<FlowEdge, 'from' | 'to' | 'kind' | 'marks'>[],
  declared: readonly Pair[],
  runtimeOnly: readonly Pair[],
): { edges: number; notInSpec: number } {
  const marks = new Map<string, Set<EdgeMark>>();
  const add = (p: Pair, list: readonly EdgeMark[]) => {
    if (p.from === p.to || !cards.has(p.from) || !cards.has(p.to)) return;
    const key = `${p.from}→${p.to}`;
    const set = marks.get(key) ?? new Set<EdgeMark>();
    list.forEach((m) => set.add(m));
    marks.set(key, set);
  };
  for (const e of edges) if (e.kind !== 'contains' && e.kind !== 'proposed') add(e, e.marks ?? []);
  for (const d of declared) add(d, ['declared']);
  for (const r of runtimeOnly) add(r, ['runtime']);
  const notInSpec = [...marks.values()].filter((s) => !s.has('declared') && (s.has('code') || s.has('runtime'))).length;
  return { edges: marks.size, notInSpec };
}

/** The line under the chart title: `4 components · 3 layers · 9 edges · 2 not in spec`.
 *  `layers` is left out when the specs have none. */
export function chartSummary(s: { components: number; layers: number; edges: number; notInSpec: number }): string {
  const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;
  return [
    plural(s.components, 'component', 'components'),
    s.layers > 0 && plural(s.layers, 'layer', 'layers'),
    plural(s.edges, 'edge', 'edges'),
    `${s.notInSpec} not in spec`,
  ]
    .filter(Boolean)
    .join(' · ');
}

/** The zoom as a whole percent. */
export function zoomPercent(zoom: number): string {
  return `${Math.round(zoom * 100)}%`;
}

/** Threads that wait for the user: blocked, error or done (the top bar's bell). */
export function attentionCount(threads: readonly Pick<AgentThreadHeader, 'status'>[]): number {
  return threads.filter((t) => t.status === 'blocked' || t.status === 'error' || t.status === 'done').length;
}
