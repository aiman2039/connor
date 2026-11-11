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
  undeclared: { color: 'var(--notspec-dim)', dash: '7 6', label: GAP_TEXT.undeclared },
  'no-code': { color: 'var(--edge-idle)', dash: '2 4', label: GAP_TEXT['no-code'] },
  runtime: { color: 'var(--runtime)', label: 'also seen at runtime' },
};

/** A pair an imported runtime trace saw that no spec line declares and no code edge
 *  backs: dotted amber with the label `runtime only`. */
export const RUNTIME_ONLY_STYLE = { color: 'var(--notspec)', dash: '0.5 6', width: 2.4, label: 'runtime only' } as const;

/** The pairs of `seen` (card ids) with no declared or code edge between the same cards. */
export function runtimeOnlyPairs(
  seen: readonly { from: string; to: string }[],
  known: readonly { from: string; to: string }[],
): { from: string; to: string }[] {
  const have = new Set(known.map((e) => `${e.from}→${e.to}`));
  const out = new Map<string, { from: string; to: string }>();
  for (const r of seen) if (r.from !== r.to && !have.has(`${r.from}→${r.to}`)) out.set(`${r.from}→${r.to}`, { from: r.from, to: r.to });
  return [...out.values()];
}

/** The legend keys of one edge's marks; none for an edge with no marks (other modes). */
export function markKeys(marks: ReadonlySet<EdgeMark>): MarkKey[] {
  const keys: MarkKey[] = [];
  if (marks.has('declared') || marks.has('code')) keys.push(markGap(marks) ?? 'agree');
  if (marks.has('runtime')) keys.push('runtime');
  return keys;
}

/** One edge of a component to another card, with the marks of that pair. */
export interface NeighborEdge {
  /** The card id at the other end. */
  other: string;
  marks: Set<EdgeMark>;
}

/** The marked edges out of and into the card `id`, one per other card, sorted by id.
 *  `runtime` holds `from→to` of the folders an imported trace saw; `folderOf` maps a card
 *  id to its folder. Pairs with no marks (containment, other modes) are left out. */
export function neighborEdges(
  edges: readonly Pick<FlowEdge, 'from' | 'to' | 'marks'>[],
  id: string,
  runtime: ReadonlySet<string>,
  folderOf: (id: string) => string | undefined,
  /** The cards on screen: a pair seen only at runtime has no edge, so its other end comes
   *  from here (#825). */
  cards: readonly string[] = [],
): { dependsOn: NeighborEdge[]; usedBy: NeighborEdge[] } {
  const seen = (from: string, to: string) => runtime.has(`${folderOf(from)}→${folderOf(to)}`);
  const collect = (others: Iterable<string>, out: boolean): NeighborEdge[] =>
    [...new Set(others)]
      .filter((other) => other !== id)
      .sort()
      .map((other) => {
        const [from, to] = out ? [id, other] : [other, id];
        return { other, marks: pairMarks(edges, from, to, seen(from, to)) };
      })
      .filter((n) => n.marks.size > 0);
  return {
    dependsOn: collect(
      [...edges.filter((e) => e.from === id).map((e) => e.to), ...cards.filter((c) => seen(id, c))],
      true,
    ),
    usedBy: collect(
      [...edges.filter((e) => e.to === id).map((e) => e.from), ...cards.filter((c) => seen(c, id))],
      false,
    ),
  };
}

/** Edges found in code or seen at runtime that no `uses` line or flow step declares. */
export function notInSpec(list: readonly NeighborEdge[]): NeighborEdge[] {
  return list.filter((n) => !n.marks.has('declared') && (n.marks.has('code') || n.marks.has('runtime')));
}

/** An edge stays when one of its marks is shown; an edge with no marks (containment,
 *  other views) always stays. */
export function edgeShown(marks: ReadonlySet<EdgeMark>, shown: ReadonlySet<EdgeMark>): boolean {
  return marks.size === 0 || [...marks].some((m) => shown.has(m));
}

/** The marks of a check claim: a declared `uses` (proven = also in code). A finding has
 *  none, so it is always drawn: the chart follows `connor check`. */
export function overlayMarks(status: string): Set<EdgeMark> {
  if (status === 'ok') return new Set<EdgeMark>(['declared', 'code']);
  if (status === 'unused' || status === 'excepted' || status === 'unchecked') return new Set<EdgeMark>(['declared']);
  return new Set();
}
