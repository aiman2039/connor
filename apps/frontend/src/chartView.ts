import type { FlowEdge } from './types.js';

/** Stable identity of a directed edge between two nodes. */
export function edgeKey(edge: Pick<FlowEdge, 'from' | 'to'>): string {
  return `${edge.from}→${edge.to}`;
}

/** While a trace is shown, keep only the edges the trace walked (its path), not every
 *  edge that happens to connect two traced nodes. `null` = no trace active. */
export function keepTraceEdges<T extends Pick<FlowEdge, 'from' | 'to'>>(
  edges: T[],
  traceEdges: ReadonlySet<string> | null,
): T[] {
  return traceEdges ? edges.filter((e) => traceEdges.has(edgeKey(e))) : edges;
}
