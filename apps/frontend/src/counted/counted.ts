import type { FlowEdge } from '../api/types.js';

/** An edge `connor check` also counts: a resolved (SCIP) reference or a manifest line.
 *  Import-name matches (`call-import`), textual HTTP path matches and model edges
 *  (approved or not) are `inferred` and do not count. */
export function isCountedEdge(edge: Pick<FlowEdge, 'kind' | 'inferred'>): boolean {
  return (edge.kind === 'data-flow' || edge.kind === 'dependency') && !edge.inferred;
}

const pairKey = (from: string, to: string) => `${from}→${to}`;

/** `from→to` of every node pair with at least one counted edge. */
export function countedPairs(edges: readonly Pick<FlowEdge, 'from' | 'to' | 'kind' | 'inferred'>[]): Set<string> {
  return new Set(edges.filter(isCountedEdge).map((e) => pairKey(e.from, e.to)));
}

/** A drawn code edge with no counted edge behind it: drawn faint and never red. Containment
 *  and declared `uses` are not code edges. */
export function isUncounted(edge: Pick<FlowEdge, 'from' | 'to' | 'kind'>, counted: ReadonlySet<string>): boolean {
  return edge.kind !== 'contains' && edge.kind !== 'uses' && !counted.has(pairKey(edge.from, edge.to));
}

/** Class of a chart edge that the check does not count. */
export const UNCOUNTED_CLASS = 'edge-uncounted';

/** Most opacity an uncounted edge gets (strong when it touches the focused card). */
export function uncountedOpacity(strong: boolean): number {
  return strong ? 0.55 : 0.25;
}

/** Dash of an uncounted edge. */
export const UNCOUNTED_DASH = '5 4';

/** True when a drawn chart edge may show a violation (red): not marked uncounted and not
 *  a model proposal. */
export function canShowViolation(edge: { className?: string }): boolean {
  const names = (edge.className ?? '').split(/\s+/);
  return !names.includes(UNCOUNTED_CLASS) && !names.includes('proposal-edge');
}
