import type { FlowEdge, FlowNode, GraphMode } from '../api/types.js';
import { filterByRole, keepTraceEdges } from '../chart/chartView.js';
import { withoutIdleRoot } from '../chart/componentLevel.js';

/** Children per parent slug: root nodes come from the component scan, which does not count them. */
export function childCounts(nodes: readonly FlowNode[]): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const n of nodes) {
    if (n.parent) counts[n.parent] = (counts[n.parent] ?? 0) + 1;
  }
  return counts;
}

/** Functions view root: entry points (routes, main), their handlers, and the handlers' direct callees. */
export function entryNeighbourhood(nodes: FlowNode[], edges: readonly FlowEdge[]): FlowNode[] {
  let frontier = new Set(nodes.filter((n) => n.entry).map((n) => n.id));
  const keep = new Set(frontier);
  for (let hop = 0; hop < 2; hop++) {
    const next = new Set<string>();
    for (const e of edges) {
      if (frontier.has(e.from) && !keep.has(e.to)) next.add(e.to);
    }
    next.forEach((id) => keep.add(id));
    frontier = next;
  }
  const shown = nodes.filter((n) => keep.has(n.id));
  return shown.length > 0 ? shown : nodes;
}

/** The cards of a level before paging: a trace, the top-level components, or the drilled level. */
export function levelNodes(f: {
  nodes: FlowNode[];
  edges: FlowEdge[];
  levelKind: string;
  graphMode: GraphMode;
  traceOrder: string[];
  roleFilter: Set<string>;
  showHierarchyEdges: boolean;
}): FlowNode[] {
  const { nodes, edges } = f;
  if (f.traceOrder.length > 0) {
    const keep = new Set(f.traceOrder);
    const traced = nodes.filter((n) => keep.has(n.id));
    if (traced.length > 0) return traced;
  }
  if (f.levelKind !== 'root') return nodes;
  if (f.graphMode === 'functions') return entryNeighbourhood(nodes, edges);
  const top = filterByRole(
    nodes.filter((n) => !n.parent || n.parent === 'root'),
    f.roleFilter,
  );
  return f.graphMode === 'components' && !f.showHierarchyEdges ? withoutIdleRoot(top, edges) : top;
}

/** The edges between visible cards that the edge-layer toggles keep (a trace keeps its own). */
export function layerEdges(
  edges: FlowEdge[],
  visibleIds: Set<string>,
  onPath: Set<string> | null,
  show: { hierarchy: boolean; dependency: boolean; dataFlow: boolean },
): FlowEdge[] {
  return keepTraceEdges(edges, onPath).filter((e) => {
    if (!visibleIds.has(e.from) || !visibleIds.has(e.to)) return false;
    if (e.kind === 'contains') return show.hierarchy;
    if (e.inferred || e.kind === 'data-flow') return show.dataFlow;
    return show.dependency;
  });
}
